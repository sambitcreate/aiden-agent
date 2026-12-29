//! Steering-aware foreground subagent batch coordinator
//! (1:1 port of `main/services/subagents/subagent-chat-batch.ts`), one per generation.
//!
//! Ordinarily the `subagent` tool returns the settled batch directly. When the
//! person steers while helpers are working, `SubagentChatBatch` lets the parent
//! runtime deliver their input while the same generation owns the running work,
//! then delivers the ordered reports automatically for synthesis.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::{AgentMessage, AgentToolResultMessage, CancelSignal};
use aiden_json::Object;
use aiden_pi_ai::{Content, StopReason, ToolCall};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const QUEUED_GUIDANCE: &str =
    "New guidance arrived before this helper call could start. Read it before dispatching helpers.";
const STILL_WORKING: &str = "The helpers are still working. Respond to the new chat message. Their findings will arrive automatically for one combined answer.";
const NOTHING_STARTED: &str = "Nothing was started: the current helpers are still working, and only their reports will arrive automatically. Call again with these tasks after they finish.";
const ENDED_EARLY: &str = "The helper batch ended before it could return its findings.";
const CANCELLED: &str = "Subagent chat batch cancelled.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishTurnAction {
    Continue,
}

#[derive(Debug, Clone)]
pub struct ChatBatchTurnInfo {
    pub stop_reason: StopReason,
    pub tool_results_len: usize,
}

struct DeferredReport {
    tool_call_id: String,
    work: u64,
    result: Option<String>,
    delivered: bool,
}

/// One dispatched batch, its result once it ended.
#[derive(Clone)]
struct Work {
    id: u64,
    done: watch::Receiver<Option<Result<String, String>>>,
}

impl Work {
    /// Waits for the batch to end (`None` when its task is gone without an answer).
    async fn ended(mut self) -> Option<Result<String, String>> {
        self.done.wait_for(Option::is_some).await.ok().and_then(|done| done.clone())
    }
}

type QueuedInputProbe = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Default)]
struct BatchState {
    works: u64,
    active: Option<Work>,
    reports: Vec<DeferredReport>,
    follow_up_credit: bool,
    has_queued_input: Option<QueuedInputProbe>,
}

/// Coordinates steering and deferred synthesis reports for foreground subagent batches.
pub struct SubagentChatBatch {
    state: Arc<Mutex<BatchState>>,
    /// Counts the person's inputs: a wait that started before one sees it, however soon it comes.
    wake: watch::Sender<u64>,
    controller: CancellationToken,
}

impl Default for SubagentChatBatch {
    fn default() -> Self {
        Self::new()
    }
}

fn lock(state: &Mutex<BatchState>) -> MutexGuard<'_, BatchState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SubagentChatBatch {
    pub fn new() -> Self {
        Self { state: Arc::default(), wake: watch::channel(0).0, controller: CancellationToken::new() }
    }

    pub fn set_has_queued_input(&self, probe: QueuedInputProbe) {
        lock(&self.state).has_queued_input = Some(probe);
    }

    fn has_queued_input(&self) -> bool {
        let probe = lock(&self.state).has_queued_input.clone();
        probe.is_some_and(|probe| probe())
    }

    /// Notifies the batch that new user guidance arrived; grants one follow-up renewal credit
    /// and wakes any waiting `run()` / `finish_turn()` call so the parent can respond.
    pub fn user_input(&self) {
        lock(&self.state).follow_up_credit = true;
        self.wake.send_modify(|inputs| *inputs += 1);
    }

    /// Runs a foreground subagent tool invocation under steering coordination. `execute` gets the
    /// batch's scope (the call's `signal`, or the generation's end) and whether the person's
    /// message renewed the helper budget for this one follow-up.
    pub async fn run<F>(
        &self,
        tool_call_id: &str,
        follow_up: bool,
        signal: Option<CancelSignal>,
        execute: F,
    ) -> Result<String, String>
    where
        F: FnOnce(CancellationToken, bool) -> BoxFuture<'static, Result<String, String>> + Send + 'static,
    {
        if self.has_queued_input() {
            return Ok(QUEUED_GUIDANCE.to_owned());
        }
        let scope = self.controller.child_token();
        // Before the work starts, so input that comes at once is not missed.
        let mut woken = self.wake.subscribe();
        let (ended, done) = watch::channel(None);
        let (work, prior, renewed) = {
            let mut state = lock(&self.state);
            let renewed = follow_up && state.follow_up_credit;
            // Only a single follow-up the person asked for queues behind the batch; anything
            // else, a mixed follow-up batch included, starts nothing.
            if state.active.is_some() && !renewed {
                return Ok(NOTHING_STARTED.to_owned());
            }
            if renewed {
                state.follow_up_credit = false;
            }
            if scope.is_cancelled() || signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
                return Err(CANCELLED.to_owned());
            }
            state.works += 1;
            let work = Work { id: state.works, done };
            (work.clone(), state.active.replace(work), renewed)
        };
        let (state, work_scope, id) = (Arc::clone(&self.state), scope.clone(), work.id);
        tokio::spawn(async move {
            let running = async {
                // One batch owns the generation ledger at a time. A follow-up may arrive while a
                // sibling is still finishing. Its history is loaded at dispatch.
                if let Some(prior) = prior {
                    prior.ended().await;
                }
                if work_scope.is_cancelled() {
                    return Err(CANCELLED.to_owned());
                }
                execute(work_scope.clone(), renewed).await
            };
            tokio::pin!(running);
            let stopped = async {
                match &signal {
                    Some(signal) => signal.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            let result = tokio::select! {
                result = &mut running => result,
                () = stopped => {
                    work_scope.cancel();
                    running.await
                }
            };
            let mut state = lock(&state);
            let report = result.clone().unwrap_or_else(|_| ENDED_EARLY.to_owned());
            for waiting in state.reports.iter_mut().filter(|report| report.work == id) {
                waiting.result = Some(report.clone());
            }
            if state.active.as_ref().is_some_and(|active| active.id == id) {
                state.active = None;
            }
            ended.send_replace(Some(result));
        });

        if !self.has_queued_input() {
            tokio::select! {
                biased;
                () = scope.cancelled() => return Err(CANCELLED.to_owned()),
                result = work.clone().ended() => {
                    if scope.is_cancelled() {
                        return Err(CANCELLED.to_owned());
                    }
                    return result.unwrap_or_else(|| Err(ENDED_EARLY.to_owned()));
                }
                _ = woken.changed() => {}
            }
        }
        if scope.is_cancelled() {
            return Err(CANCELLED.to_owned());
        }
        let mut state = lock(&self.state);
        // The batch may have ended in between: its report is ready then.
        let result = work.done.borrow().clone().map(|result| result.unwrap_or_else(|_| ENDED_EARLY.to_owned()));
        state.reports.push(DeferredReport {
            tool_call_id: tool_call_id.to_owned(),
            work: work.id,
            result,
            delivered: false,
        });
        Ok(STILL_WORKING.to_owned())
    }

    /// Called at the end of a parent turn: if deferred reports are still undelivered, waits for
    /// the active batch (unless woken/aborted) and returns `Some(FinishTurnAction::Continue)`.
    pub async fn finish_turn(
        &self,
        turn: &ChatBatchTurnInfo,
        signal: Option<&CancelSignal>,
    ) -> Option<FinishTurnAction> {
        if turn.tool_results_len > 0 || matches!(turn.stop_reason, StopReason::Error | StopReason::Aborted) {
            return None;
        }
        let mut woken = self.wake.subscribe();
        let active = {
            let state = lock(&self.state);
            if !state.reports.iter().any(|report| !report.delivered) {
                return None;
            }
            state.active.clone()
        };
        if let Some(active) = active
            && !self.has_queued_input()
        {
            let stopped = async {
                match signal {
                    Some(signal) => signal.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = active.ended() => {}
                _ = woken.changed() => {}
                () = stopped => {}
            }
        }
        (!signal.is_some_and(CancelSignal::is_cancelled)).then_some(FinishTurnAction::Continue)
    }

    /// Replaces receipt tool results in one request's `messages` with every deferred report that is
    /// ready, or appends a tool call with its result if the original receipt was compacted away.
    /// The transcript keeps the receipts, so every later request needs this again.
    pub fn context(&self, mut messages: Vec<AgentMessage>, now: f64) -> Vec<AgentMessage> {
        let mut state = lock(&self.state);
        for message in &mut messages {
            let AgentMessage::ToolResult(receipt) = message else { continue };
            if receipt.tool_name != "subagent" {
                continue;
            }
            let ready = state.reports.iter_mut().find(|report| report.tool_call_id == receipt.tool_call_id);
            if let Some((report, text)) = ready.and_then(|report| report.result.clone().map(|text| (report, text))) {
                report.delivered = true;
                receipt.content = vec![Content::text(text)];
            }
        }
        for report in state.reports.iter_mut().filter(|report| !report.delivered) {
            let Some(text) = &report.result else { continue };
            let last = messages.iter().rev().find_map(|message| match message {
                AgentMessage::Assistant(assistant) => Some(assistant.clone()),
                _ => None,
            });
            let Some(mut call) = last else { continue };
            let id = format!("{}_report", report.tool_call_id);
            call.content = vec![Content::ToolCall(ToolCall {
                id: id.clone(),
                name: "subagent".to_owned(),
                arguments: Object::new(),
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            })];
            call.stop_reason = StopReason::ToolUse;
            call.timestamp = now;
            messages.push(AgentMessage::Assistant(call));
            messages.push(AgentMessage::ToolResult(AgentToolResultMessage {
                tool_call_id: id,
                tool_name: "subagent".to_owned(),
                content: vec![Content::text(text.clone())],
                is_error: false,
                details: None,
                usage: None,
                duration_ms: None,
                timestamp: now,
            }));
            report.delivered = true;
        }
        messages
    }

    /// Ends the generation's batches: nothing starts any more, and the running one is stopped and
    /// waited for.
    pub async fn close(&self) {
        self.controller.cancel();
        self.wake.send_modify(|inputs| *inputs += 1);
        let active = lock(&self.state).active.clone();
        if let Some(active) = active {
            active.ended().await;
        }
    }
}
