//! Steering-aware foreground subagent batch coordinator
//! (1:1 port of `main/services/subagents/subagent-chat-batch.ts`).
//!
//! Ordinarily the `subagent` tool returns the settled batch directly. When the
//! person steers while helpers are working, `SubagentChatBatch` lets the parent
//! runtime deliver their input while the same generation owns the running work,
//! then delivers the ordered reports automatically for synthesis.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishTurnAction {
    Continue,
}

#[derive(Debug, Clone)]
pub struct ChatBatchTurnInfo {
    pub stop_reason: String,
    pub tool_results_len: usize,
}

struct DeferredReport {
    tool_call_id: String,
    result: Option<String>,
    delivered: bool,
}

struct BatchState {
    active_done: Option<Arc<Notify>>,
    active_result: Option<Arc<Mutex<Option<String>>>>,
    reports: Vec<DeferredReport>,
    follow_up_credit: bool,
    has_queued_input: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

/// Coordinates steering and deferred synthesis reports for foreground subagent batches.
pub struct SubagentChatBatch {
    state: Arc<Mutex<BatchState>>,
    wake: Arc<Notify>,
    controller: CancellationToken,
    active_task: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Default for SubagentChatBatch {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentChatBatch {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(BatchState {
                active_done: None,
                active_result: None,
                reports: Vec::new(),
                follow_up_credit: false,
                has_queued_input: None,
            })),
            wake: Arc::new(Notify::new()),
            controller: CancellationToken::new(),
            active_task: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    pub fn set_has_queued_input(&self, f: Arc<dyn Fn() -> bool + Send + Sync>) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).has_queued_input = Some(f);
    }

    fn has_queued_input(&self) -> bool {
        let cb = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).has_queued_input.clone();
        cb.is_some_and(|f| f())
    }

    /// Notifies the batch that new user guidance arrived; grants one follow-up renewal credit
    /// and wakes any waiting `run()` / `finish_turn()` call so the parent can respond.
    pub fn user_input(&self) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).follow_up_credit = true;
        self.wake.notify_waiters();
    }

    /// Runs a foreground subagent tool invocation under steering coordination.
    pub async fn run<F>(&self, tool_call_id: &str, follow_up: bool, execute: F) -> Result<String, String>
    where
        F: FnOnce(CancellationToken, bool) -> BoxFuture<'static, Result<String, String>> + Send + 'static,
    {
        self.run_with_signal(tool_call_id, follow_up, None, execute).await
    }

    pub async fn run_with_signal<F>(
        &self,
        tool_call_id: &str,
        follow_up: bool,
        signal: Option<CancellationToken>,
        execute: F,
    ) -> Result<String, String>
    where
        F: FnOnce(CancellationToken, bool) -> BoxFuture<'static, Result<String, String>> + Send + 'static,
    {
        if self.has_queued_input() {
            return Ok("New guidance arrived before this helper call could start. Read it before dispatching helpers."
                .to_owned());
        }

        let (renewed, prior_done) = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let renewed = follow_up && st.follow_up_credit;
            if st.active_done.is_some() && !renewed {
                return Ok(
                    "Nothing was started: the current helpers are still working, and only their reports will arrive automatically. Call again with these tasks after they finish."
                        .to_owned(),
                );
            }
            if renewed {
                st.follow_up_credit = false;
            }
            (renewed, st.active_done.clone())
        };

        let scope = self.controller.child_token();
        if let Some(ref sig) = signal {
            if sig.is_cancelled() {
                scope.cancel();
            } else {
                let s = scope.clone();
                let sig_clone = sig.clone();
                tokio::spawn(async move {
                    sig_clone.cancelled().await;
                    s.cancel();
                });
            }
        }
        if scope.is_cancelled() {
            return Err("Subagent chat batch cancelled.".to_owned());
        }

        let done_notify = Arc::new(Notify::new());
        let result_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let (tx, rx) = oneshot::channel::<Result<String, String>>();
        let tool_call_id_owned = tool_call_id.to_owned();

        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.active_done = Some(done_notify.clone());
            st.active_result = Some(result_slot.clone());
        }

        let state_bg = self.state.clone();
        let scope_bg = scope.clone();
        let done_bg = done_notify.clone();
        let result_bg = result_slot.clone();
        let call_id_bg = tool_call_id_owned.clone();

        let handle = tokio::spawn(async move {
            if let Some(prior) = prior_done {
                let notified = prior.notified();
                tokio::select! {
                    _ = notified => {}
                    _ = scope_bg.cancelled() => {}
                }
            }
            let outcome = if scope_bg.is_cancelled() {
                Err("Subagent chat batch cancelled.".to_owned())
            } else {
                execute(scope_bg.clone(), renewed).await
            };
            let settled_text = match &outcome {
                Ok(text) => text.clone(),
                Err(_) => "The helper batch ended before it could return its findings.".to_owned(),
            };
            *result_bg.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(settled_text.clone());
            {
                let mut st = state_bg.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                for rep in &mut st.reports {
                    if rep.tool_call_id == call_id_bg && rep.result.is_none() {
                        rep.result = Some(settled_text.clone());
                    }
                }
                if st.active_done.as_ref().is_some_and(|n| Arc::ptr_eq(n, &done_bg)) {
                    st.active_done = None;
                    st.active_result = None;
                }
            }
            done_bg.notify_waiters();
            drop(tx.send(outcome));
        });
        *self.active_task.lock().await = Some(handle);

        let wake_notified = self.wake.notified();
        tokio::pin!(wake_notified);

        if self.has_queued_input() {
            self.register_deferred_report(&tool_call_id_owned, &result_slot);
            return Ok(
                "The helpers are still working. Respond to the new chat message. Their findings will arrive automatically for one combined answer."
                    .to_owned(),
            );
        }

        tokio::select! {
            res = rx => {
                if scope.is_cancelled() {
                    return Err("Subagent chat batch cancelled.".to_owned());
                }
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err("Subagent chat batch ended unexpectedly.".to_owned()),
                }
            }
            _ = &mut wake_notified => {
                if scope.is_cancelled() {
                    return Err("Subagent chat batch cancelled.".to_owned());
                }
                self.register_deferred_report(&tool_call_id_owned, &result_slot);
                Ok("The helpers are still working. Respond to the new chat message. Their findings will arrive automatically for one combined answer.".to_owned())
            }
            _ = scope.cancelled() => {
                Err("Subagent chat batch cancelled.".to_owned())
            }
        }
    }

    fn register_deferred_report(&self, tool_call_id: &str, result_slot: &Arc<Mutex<Option<String>>>) {
        let already = result_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.reports.push(DeferredReport { tool_call_id: tool_call_id.to_owned(), result: already, delivered: false });
    }

    /// Called at the end of a parent turn: if deferred reports are still undelivered, waits for
    /// the active batch (unless woken/aborted) and returns `Some(FinishTurnAction::Continue)`.
    pub async fn finish_turn(
        &self,
        turn: &ChatBatchTurnInfo,
        signal: Option<&CancellationToken>,
    ) -> Option<FinishTurnAction> {
        if turn.tool_results_len > 0 || turn.stop_reason == "error" || turn.stop_reason == "aborted" {
            return None;
        }
        let (has_undelivered, active_done) = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (st.reports.iter().any(|r| !r.delivered), st.active_done.clone())
        };
        if !has_undelivered {
            return None;
        }
        if let Some(done) = active_done {
            let done_fut = done.notified();
            let wake_fut = self.wake.notified();
            if let Some(sig) = signal {
                tokio::select! {
                    _ = done_fut => {}
                    _ = wake_fut => {}
                    _ = sig.cancelled() => {}
                }
            } else {
                tokio::select! {
                    _ = done_fut => {}
                    _ = wake_fut => {}
                }
            }
        }
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return None;
        }
        Some(FinishTurnAction::Continue)
    }

    /// Replaces receipt toolResult entries in `messages` with any ready deferred reports, or
    /// appends a synthetic toolCall+toolResult pair if the original receipt was compacted away.
    pub fn context(&self, messages: &[Value]) -> Vec<Value> {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !st.reports.iter().any(|r| r.result.is_some()) {
            return messages.to_vec();
        }
        let mut out: Vec<Value> = messages
            .iter()
            .map(|msg| {
                let role = msg.get("role").and_then(Value::as_str);
                let tool_name = msg.get("toolName").and_then(Value::as_str);
                let call_id = msg.get("toolCallId").and_then(Value::as_str);
                if role == Some("toolResult")
                    && tool_name == Some("subagent")
                    && let Some(cid) = call_id
                    && let Some(rep) = st.reports.iter_mut().find(|r| r.tool_call_id == cid && r.result.is_some())
                {
                    rep.delivered = true;
                    let mut cloned = msg.clone();
                    if let Some(obj) = cloned.as_object_mut() {
                        obj.insert(
                            "content".to_owned(),
                            json!([{ "type": "text", "text": rep.result.as_deref().unwrap_or_default() }]),
                        );
                    }
                    return cloned;
                }
                msg.clone()
            })
            .collect();

        for rep in &mut st.reports {
            if rep.delivered {
                continue;
            }
            let Some(ref text) = rep.result else {
                continue;
            };
            let Some(assistant) =
                out.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("assistant")).cloned()
            else {
                continue;
            };
            let id = format!("{}_report", rep.tool_call_id);
            let mut synth_call = assistant;
            if let Some(obj) = synth_call.as_object_mut() {
                obj.insert(
                    "content".to_owned(),
                    json!([{ "type": "toolCall", "id": id, "name": "subagent", "arguments": {} }]),
                );
                obj.insert("stopReason".to_owned(), json!("toolUse"));
            }
            out.push(synth_call);
            out.push(json!({
                "role": "toolResult",
                "toolName": "subagent",
                "toolCallId": id,
                "isError": false,
                "content": [{ "type": "text", "text": text }],
            }));
            rep.delivered = true;
        }
        out
    }

    pub async fn close(&self) {
        self.controller.cancel();
        self.wake.notify_waiters();
        let handle = self.active_task.lock().await.take();
        if let Some(h) = handle {
            drop(h.await);
        }
    }
}
