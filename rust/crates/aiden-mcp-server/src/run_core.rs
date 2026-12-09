//! The chat-run core: what any caller that starts chat turns through the Remote chat and stream
//! services needs in order to follow them.
//!
//! 1:1 port of `main/services/chat-orchestration/run-core.ts`:
//! - a run snapshot (running, waiting for the person, done or failed),
//! - a bounded wait that answers as soon as the run stops running,
//! - the runs each owner started, and
//! - request dedupe, so a retried request joins or replays the first one.
//!
//! Runs are grouped by an owner key (an outside app's id). The core admits everything: rate
//! limits, run caps and pending-request caps belong to the caller.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::tools::{AidenMcpServices, BoxFuture, McpCallToolResult, McpError, McpResult, McpStreamStatus};

/// `CHAT_RUN_TERMINAL_STATES`.
pub const CHAT_RUN_TERMINAL_STATES: [&str; 4] = ["done", "error", "cancelled", "interrupted"];
/// `CHAT_RUN_MESSAGE_TEXT_LIMIT`: one message's text, as a caller reads it; longer text is cut.
pub const CHAT_RUN_MESSAGE_TEXT_LIMIT: usize = 20_000;
/// Answered requests remembered for replay; unanswered ones are never evicted.
const REQUEST_CACHE_LIMIT: usize = 128;
/// How often a wait re-reads a run's status between pushed events.
const WAIT_POLL: Duration = Duration::from_millis(100);
const UNTRACKED_RUN: &str = "Aiden no longer tracks this run. Read the chat with aiden_chat_read for its result.";

pub fn is_terminal_state(state: &str) -> bool {
    CHAT_RUN_TERMINAL_STATES.contains(&state)
}

/// `ChatRunWaitOutcome`.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatRunWaitOutcome {
    /// The run stopped running, or is still running when the wait timed out.
    Snapshot(Value),
    /// The owner was forgotten (revoked) or the run's stream closed while waiting.
    Closed,
    /// The caller's signal aborted while waiting.
    Aborted,
}

/// `ChatRunPendingRequests`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatRunPendingRequests {
    pub owner: usize,
    pub total: usize,
}

type RequestOutcome = McpResult<McpCallToolResult>;

struct RequestEntry {
    settled: bool,
    result: watch::Receiver<Option<RequestOutcome>>,
}

#[derive(Default)]
struct RequestCache {
    order: VecDeque<String>,
    entries: HashMap<String, (u64, RequestEntry)>,
    next_generation: u64,
}

/// `ChatRunCore`.
pub struct ChatRunCore {
    answer_in: Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>,
    runs: StdMutex<HashMap<String, HashSet<String>>>,
    waits: StdMutex<HashMap<String, CancellationToken>>,
    requests: Arc<StdMutex<RequestCache>>,
}

fn lock<T>(mutex: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn request_key(owner: &str, request_id: &str) -> String {
    format!("{owner}\u{0}{request_id}")
}

impl ChatRunCore {
    /// `answer_in`: where the person answers an approval or a question ("Aiden on Studio Mac").
    pub fn new(answer_in: Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>) -> Self {
        Self {
            answer_in,
            runs: StdMutex::new(HashMap::new()),
            waits: StdMutex::new(HashMap::new()),
            requests: Arc::new(StdMutex::new(RequestCache::default())),
        }
    }

    /// `track(owner, runId)`.
    pub fn track(&self, owner: &str, run_id: &str) {
        lock(&self.runs).entry(owner.to_owned()).or_default().insert(run_id.to_owned());
    }

    /// `liveRuns`: how many of this owner's runs are still going; finished ones are dropped.
    pub fn live_runs(&self, services: &dyn AidenMcpServices, owner: &str) -> usize {
        let mut runs = lock(&self.runs);
        let Some(set) = runs.get_mut(owner) else { return 0 };
        set.retain(|run_id| {
            services.stream_status(owner, run_id).is_ok_and(|status| !is_terminal_state(&status.state))
        });
        set.len()
    }

    /// `status`: the stream status of a run this owner can see in this chat.
    pub fn status(
        &self,
        services: &dyn AidenMcpServices,
        owner: &str,
        chat_id: &str,
        run_id: &str,
    ) -> McpResult<McpStreamStatus> {
        let status = services.stream_status(owner, run_id).map_err(|_| McpError::Refusal(UNTRACKED_RUN.to_owned()))?;
        if status.chat_id != chat_id {
            return Err(McpError::Refusal(UNTRACKED_RUN.to_owned()));
        }
        Ok(status)
    }

    /// `snapshot`.
    pub async fn snapshot(
        &self,
        services: &dyn AidenMcpServices,
        owner: &str,
        chat_id: &str,
        run_id: &str,
        with_reply: bool,
    ) -> McpResult<Value> {
        let status = self.status(services, owner, chat_id, run_id)?;
        let answer_in = (self.answer_in)().await;
        if !is_terminal_state(&status.state) {
            if services.pending_question(owner, run_id) {
                return Ok(
                    json!({ "chatId": chat_id, "runId": run_id, "state": "waiting_for_input", "answerIn": answer_in }),
                );
            }
            let approval = services.pending_approval(owner, run_id);
            if approval.is_some() || status.state == "waiting_for_approval" {
                let mut out = json!({ "chatId": chat_id, "runId": run_id, "state": "waiting_for_approval", "approveIn": answer_in });
                if let Some(approval) = approval {
                    out["approval"] = json!({
                        "toolName": approval.tool_name,
                        "summary": approval.summary,
                        "expiresAt": approval.expires_at,
                    });
                }
                return Ok(out);
            }
            return Ok(json!({ "chatId": chat_id, "runId": run_id, "state": "running" }));
        }
        if status.state == "done" || status.state == "cancelled" {
            let reply = if with_reply { last_assistant_message(services, chat_id).await } else { None };
            let mut out = json!({
                "chatId": chat_id,
                "runId": run_id,
                "state": "done",
                "outcome": if status.state == "cancelled" { "stopped" } else { "completed" },
            });
            if let Some(reply) = reply {
                out["reply"] = reply;
            }
            return Ok(out);
        }
        Ok(json!({
            "chatId": chat_id,
            "runId": run_id,
            "state": "failed",
            "reason": if status.state == "interrupted" { "interrupted" } else { "error" },
        }))
    }

    /// `wait`: waits up to `timeout` for the run to stop running. A timeout never stops the run.
    pub async fn wait(
        &self,
        services: &dyn AidenMcpServices,
        owner: &str,
        chat_id: &str,
        run_id: &str,
        timeout: Duration,
        signal: CancellationToken,
    ) -> McpResult<ChatRunWaitOutcome> {
        let first = self.snapshot(services, owner, chat_id, run_id, true).await?;
        if first.get("state").and_then(Value::as_str) != Some("running") || signal.is_cancelled() {
            return Ok(ChatRunWaitOutcome::Snapshot(first));
        }
        let closed = lock(&self.waits).entry(owner.to_owned()).or_default().clone();
        let changed = Arc::new(Notify::new());
        let detach = services.watch(owner, run_id, Arc::clone(&changed));
        let deadline = tokio::time::Instant::now() + timeout;
        let mut observed: Option<Value> = None;
        let outcome = 'wait: {
            if detach.is_err() {
                break 'wait "changed";
            }
            loop {
                // A status error means the run's stream closed (revoked or removed): `onClose`.
                match services.stream_status(owner, run_id) {
                    Err(_) => break 'wait "closed",
                    Ok(status) if status.state != "running" && status.state != "queued" => {
                        match self.snapshot(services, owner, chat_id, run_id, true).await {
                            Ok(snapshot) if snapshot.get("state").and_then(Value::as_str) != Some("running") => {
                                observed = Some(snapshot);
                                break 'wait "changed";
                            }
                            Ok(_) => {}
                            Err(_) => break 'wait "changed",
                        }
                    }
                    Ok(_) => {
                        // A pending question or approval answers the wait even while `running`.
                        if services.pending_question(owner, run_id)
                            || services.pending_approval(owner, run_id).is_some()
                        {
                            if let Ok(snapshot) = self.snapshot(services, owner, chat_id, run_id, true).await {
                                observed = Some(snapshot);
                            }
                            break 'wait "changed";
                        }
                    }
                }
                tokio::select! {
                    () = signal.cancelled() => break 'wait "aborted",
                    () = closed.cancelled() => break 'wait "closed",
                    () = tokio::time::sleep_until(deadline) => break 'wait "timeout",
                    () = changed.notified() => {}
                    () = tokio::time::sleep(WAIT_POLL) => {}
                }
            }
        };
        if let Ok(detach) = detach {
            detach();
        }
        match outcome {
            "closed" => Ok(ChatRunWaitOutcome::Closed),
            "aborted" => Ok(ChatRunWaitOutcome::Aborted),
            _ => match observed {
                Some(snapshot) => Ok(ChatRunWaitOutcome::Snapshot(snapshot)),
                None => Ok(ChatRunWaitOutcome::Snapshot(self.snapshot(services, owner, chat_id, run_id, true).await?)),
            },
        }
    }

    /// `pendingRequests(owner)`: unanswered requests, for a caller's own caps.
    pub fn pending_requests(&self, owner: &str) -> ChatRunPendingRequests {
        count_pending(&lock(&self.requests), owner)
    }

    /// `request(owner, requestId, run, admit)`: requests with the same id share one outcome. `admit`
    /// runs only for a new request, before it is cached; its refusal rejects the request uncached.
    /// The request runs on its own task, so it finishes even when its caller goes away.
    pub async fn request(
        &self,
        owner: &str,
        request_id: &str,
        admit: impl FnOnce(ChatRunPendingRequests) -> McpResult<()>,
        run: BoxFuture<'static, RequestOutcome>,
    ) -> RequestOutcome {
        let key = request_key(owner, request_id);
        let mut receiver = {
            let mut cache = lock(&self.requests);
            if let Some((_, existing)) = cache.entries.get(&key) {
                existing.result.clone()
            } else {
                // The cache stays locked: `admit` sees the counts this request is checked against.
                admit(count_pending(&cache, owner))?;
                let (sender, receiver) = watch::channel(None);
                let generation = cache.next_generation;
                cache.next_generation += 1;
                cache
                    .entries
                    .insert(key.clone(), (generation, RequestEntry { settled: false, result: receiver.clone() }));
                cache.order.push_back(key.clone());
                // Only answered requests are forgotten; one still running stays for its retry.
                while cache.entries.len() > REQUEST_CACHE_LIMIT {
                    let Some(position) =
                        cache.order.iter().position(|k| cache.entries.get(k).is_some_and(|(_, entry)| entry.settled))
                    else {
                        break;
                    };
                    if let Some(evicted) = cache.order.remove(position) {
                        cache.entries.remove(&evicted);
                    }
                }
                let requests = Arc::clone(&self.requests);
                tokio::spawn(async move {
                    let outcome = run.await;
                    {
                        let mut cache = lock(&requests);
                        let current = cache.entries.get(&key).is_some_and(|(g, _)| *g == generation);
                        if current {
                            if outcome.is_ok() {
                                if let Some((_, entry)) = cache.entries.get_mut(&key) {
                                    entry.settled = true;
                                }
                            } else {
                                // A refusal or failure is not cached: the caller may retry.
                                cache.entries.remove(&key);
                                cache.order.retain(|k| k != &key);
                            }
                        }
                    }
                    let _ignored = sender.send(Some(outcome));
                });
                receiver
            }
        };
        loop {
            if let Some(outcome) = receiver.borrow().clone() {
                return outcome;
            }
            if receiver.changed().await.is_err() {
                return receiver.borrow().clone().unwrap_or(Err(McpError::Internal));
            }
        }
    }

    /// `forget(owner)`: ends this owner's waits (they answer `closed`) and forgets its runs and
    /// requests.
    pub fn forget(&self, owner: &str) {
        if let Some(token) = lock(&self.waits).remove(owner) {
            token.cancel();
        }
        lock(&self.runs).remove(owner);
        let prefix = request_key(owner, "");
        let mut cache = lock(&self.requests);
        cache.entries.retain(|key, _| !key.starts_with(&prefix));
        cache.order.retain(|key| !key.starts_with(&prefix));
    }
}

/// `projectRunMessage(message)`.
pub fn project_run_message(message: &Value) -> Value {
    let text = message.get("text").and_then(Value::as_str).unwrap_or_default();
    let count = text.chars().count();
    let truncated = count > CHAT_RUN_MESSAGE_TEXT_LIMIT;
    let mut out = Map::new();
    out.insert("id".to_owned(), message.get("id").cloned().unwrap_or(Value::Null));
    out.insert("role".to_owned(), message.get("role").cloned().unwrap_or(Value::Null));
    out.insert(
        "text".to_owned(),
        Value::String(if truncated {
            text.chars().take(CHAT_RUN_MESSAGE_TEXT_LIMIT).collect()
        } else {
            text.to_owned()
        }),
    );
    if truncated {
        out.insert("truncated".to_owned(), Value::Bool(true));
    }
    out.insert("createdAt".to_owned(), message.get("createdAt").cloned().unwrap_or(Value::Null));
    if let Some(status) = message.get("outcome").and_then(|o| o.get("status")) {
        out.insert("outcome".to_owned(), status.clone());
    }
    Value::Object(out)
}

async fn last_assistant_message(services: &dyn AidenMcpServices, chat_id: &str) -> Option<Value> {
    let window = services.messages_window(chat_id, None, 5).await.ok()?;
    window
        .get("messages")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .map(project_run_message)
}

/// Unanswered requests in `cache`, for `owner` and in total.
fn count_pending(cache: &RequestCache, owner: &str) -> ChatRunPendingRequests {
    let prefix = request_key(owner, "");
    let mut pending = ChatRunPendingRequests { owner: 0, total: 0 };
    for (key, (_, entry)) in &cache.entries {
        if entry.settled {
            continue;
        }
        pending.total += 1;
        if key.starts_with(&prefix) {
            pending.owner += 1;
        }
    }
    pending
}
