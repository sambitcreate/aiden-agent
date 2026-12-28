//! Production [`BotMessageSessions`] adapter and [`BotMessageTimer`] backed by the real
//! [`BotSessionService`] and `tokio::time`
//! (`main/services/bot-messages/real-courier.test.ts`).

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bots::messages::approvals::{
    BotApprovalAnswer, BotApprovalListener, BotApprovalOwner as CourierApprovalOwner, BotApprovalOwnerInput,
    BotApprovalPrompt as CourierApprovalPrompt, BotApprovalUnsubscribe, BotApprovals as CourierBotApprovals,
};
use aiden_bots::messages::courier::{BotMessageCallback, BotMessageSetTimerFn, BotMessageTimer};
use aiden_bots::messages::sessions::{
    BotMessageInputMetadata, BotMessageSessions, BotReplyOutcome, BotReplyWait, BotSendInput as CourierSendInput,
    BotSendResult as CourierSendResult, BotSessionError, BotSessionState as CourierSessionState, BotTaskWait,
};
use serde_json::Value;
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::oneshot;

use crate::bot_approval_tallies::BotApprovalSource;
use crate::bot_approvals::{BotApprovalOwner as RuntimeApprovalOwner, BotApprovals};
use crate::bot_session_service::{
    BotReplyOutcome as RuntimeReplyOutcome, BotSendInput as RuntimeSendInput, BotSessionErrorReason, BotSessionFailure,
    BotSessionService, BotSessionState as RuntimeSessionState,
};
use crate::error::BotSignal;

#[allow(clippy::expect_used, reason = "joining sync-to-async tokio bridge thread")]
/// Runs `fut` on `handle` from synchronous code, also from inside a runtime.
pub fn block_on_handle<F>(handle: &Handle, fut: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let inside = Handle::try_current().map(|current| current.runtime_flavor());
    if matches!(inside, Ok(RuntimeFlavor::MultiThread)) {
        // Another thread takes this one's tasks over, or a runtime with one worker would wait for itself.
        tokio::task::block_in_place(|| handle.block_on(fut))
    } else if inside.is_ok() {
        let h = handle.clone();
        std::thread::spawn(move || h.block_on(fut)).join().expect("tokio bridge thread panicked")
    } else {
        handle.block_on(fut)
    }
}

fn aiden_to_serde(val: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(val)).unwrap_or(Value::Null)
}

/// Real `tokio::time::sleep`-backed [`BotMessageSetTimerFn`] for [`aiden_bots::messages::courier::BotMessageCourier`].
pub fn tokio_bot_message_timer(handle: Handle) -> BotMessageSetTimerFn {
    Arc::new(move |fire: BotMessageCallback, delay_ms: i64| -> BotMessageTimer {
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        let cancel_tx = Mutex::new(Some(cancel_tx));
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_task = Arc::clone(&cancelled);
        let delay = Duration::from_millis(delay_ms.max(0) as u64);
        handle.spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {
                    if !cancelled_task.load(Ordering::SeqCst) {
                        fire();
                    }
                }
                _ = &mut cancel_rx => {}
            }
        });
        Box::new(move || {
            cancelled.store(true, Ordering::SeqCst);
            if let Some(tx) = cancel_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(());
            }
        })
    })
}

/// Production [`BotMessageSessions`] implementation wired directly to [`BotSessionService`].
#[derive(Clone)]
pub struct BotSessionServiceCourierAdapter {
    service: BotSessionService,
    handle: Handle,
}

impl BotSessionServiceCourierAdapter {
    /// Wrap a real [`BotSessionService`] and the tokio [`Handle`] its work runs on.
    pub fn new(service: BotSessionService, handle: Handle) -> Self {
        Self { service, handle }
    }

    /// Access the underlying [`BotSessionService`].
    pub fn service(&self) -> &BotSessionService {
        &self.service
    }

    fn block_on<F, Fut>(&self, work: F) -> Fut::Output
    where
        F: FnOnce(BotSessionService) -> Fut,
        Fut: Future + Send + 'static,
        Fut::Output: Send + 'static,
    {
        block_on_handle(&self.handle, work(self.service.clone()))
    }

    /// Run `wait` until it ends or the returned handle cancels it.
    fn watch<T, F, Fut>(&self, wait: F, done: impl FnOnce(T) + Send + 'static) -> Box<dyn FnOnce() + Send>
    where
        T: Send + 'static,
        F: FnOnce(BotSessionService, BotSignal) -> Fut,
        Fut: Future<Output = Option<T>> + Send + 'static,
    {
        let signal = BotSignal::new();
        let waiting = wait(self.service.clone(), signal.clone());
        let cancelled = signal.clone();
        self.handle.spawn(async move {
            if let Some(outcome) = waiting.await
                && !cancelled.aborted()
            {
                done(outcome);
            }
        });
        Box::new(move || signal.abort("The wait was cancelled."))
    }
}

fn session_error(error: BotSessionFailure) -> BotSessionError {
    match error.reason {
        Some(BotSessionErrorReason::ConversationBusy) => BotSessionError::conversation_busy(error.message),
        Some(reason) => BotSessionError::reason(reason.as_str(), error.message),
        None => BotSessionError { message: error.message, reason: None, name: None },
    }
}

impl BotMessageSessions for BotSessionServiceCourierAdapter {
    fn ready(&self) -> bool {
        self.service.has_sessions()
    }

    fn send(&self, bot_id: &str, input: &CourierSendInput) -> Result<CourierSendResult, BotSessionError> {
        let mut send = RuntimeSendInput::new(input.text.clone());
        send.request_id = Some(input.request_id.clone());
        send.idle_only = input.if_idle;
        send.if_not_interrupted = input.if_not_interrupted;
        send.bot_message = input
            .bot_message
            .as_ref()
            .map(|message| serde_json::to_value(message).and_then(serde_json::from_value))
            .transpose()
            .map_err(|error| BotSessionError { message: error.to_string(), reason: None, name: None })?;
        let bot_id = bot_id.to_owned();
        let sent = self.block_on(|service| async move { service.try_send(&bot_id, send).await });
        sent.map(|sent| CourierSendResult { submission_id: sent.submission_id, deduped: sent.deduped })
            .map_err(session_error)
    }

    fn state(&self, bot_id: &str) -> CourierSessionState {
        let bot_id = bot_id.to_owned();
        match self.block_on(|service| async move { service.state(&bot_id).await }) {
            Ok(RuntimeSessionState::Idle) => CourierSessionState::Idle,
            Ok(RuntimeSessionState::NeedsModel) => CourierSessionState::NeedsModel,
            Ok(RuntimeSessionState::Running { submission_id }) => CourierSessionState::Running { submission_id },
            Ok(RuntimeSessionState::Interrupted { submission_id }) => {
                CourierSessionState::Interrupted { submission_id }
            }
            Ok(RuntimeSessionState::Paused { since, by, interrupted }) => {
                CourierSessionState::Paused { since, by, interrupted }
            }
            Ok(RuntimeSessionState::ModelError { message }) | Err(message) => {
                CourierSessionState::ModelError { message }
            }
        }
    }

    fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Option<String> {
        let (bot_id, request_id) = (bot_id.to_owned(), request_id.to_owned());
        self.block_on(
            |service| async move { service.submission_for_request(&bot_id, &request_id).await.ok().flatten() },
        )
    }

    fn await_reply(&self, bot_id: &str, submission_id: &str, done: BotReplyWait) -> Box<dyn FnOnce() + Send> {
        let (bot_id, submission_id) = (bot_id.to_owned(), submission_id.to_owned());
        self.watch(
            |service, signal| async move {
                let outcome = service.reply_outcome(&bot_id, &submission_id, signal.clone()).await;
                Some(match outcome {
                    Ok(RuntimeReplyOutcome::Completed { text }) => BotReplyOutcome::Completed { text },
                    Ok(RuntimeReplyOutcome::Failed { error, .. }) => BotReplyOutcome::Failed { error },
                    Ok(RuntimeReplyOutcome::Interrupted { settled }) => BotReplyOutcome::Interrupted { settled },
                    Err(_) if signal.aborted() => return None,
                    // The Bot could not be opened. Its reply may still exist, so it is not called lost.
                    Err(_) => BotReplyOutcome::Interrupted { settled: false },
                })
            },
            done,
        )
    }

    fn mark_silent(&self, bot_id: &str, submission_id: &str) {
        let (bot_id, submission_id) = (bot_id.to_owned(), submission_id.to_owned());
        // A reply that cannot be marked stays visible, which is the safe way round.
        let _ = self.block_on(|service| async move { service.mark_silent(&bot_id, &submission_id).await });
    }

    fn append_entry(&self, bot_id: &str, kind: &str, data: aiden_json::Value) -> Result<(), String> {
        let (bot_id, kind, data) = (bot_id.to_owned(), kind.to_owned(), aiden_to_serde(&data));
        self.block_on(|service| async move { service.append_entry(&bot_id, &kind, Some(data), None).await.map(|_| ()) })
    }

    fn await_message_task_settlement(
        &self,
        bot_id: &str,
        task_id: &str,
        done: BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        let (bot_id, task_id) = (bot_id.to_owned(), task_id.to_owned());
        Some(self.watch(
            |service, signal| async move {
                // Unknown is not settled: the receipt it guards must outlive a tool that may replay.
                Some(service.await_message_task_settlement(&bot_id, &task_id, signal).await.unwrap_or(false))
            },
            done,
        ))
    }
}

/// The courier's view of the one approval registry Bot turns wait on.
pub struct BotCourierApprovals(BotApprovals);

impl BotCourierApprovals {
    /// The view of `approvals`.
    pub fn new(approvals: BotApprovals) -> Self {
        Self(approvals)
    }
}

fn courier_owner(owner: &RuntimeApprovalOwner) -> CourierApprovalOwner {
    let text = |input: &Value, key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
    CourierApprovalOwner {
        run_id: owner.run_id.clone(),
        inputs: owner
            .inputs
            .iter()
            .map(|input| BotApprovalOwnerInput {
                submission_id: text(input, "submissionId").unwrap_or_default(),
                request_id: text(input, "requestId"),
                bot_message: input
                    .get("botMessage")
                    .and_then(|message| serde_json::from_value::<BotMessageInputMetadata>(message.clone()).ok()),
            })
            .collect(),
    }
}

impl CourierBotApprovals for BotCourierApprovals {
    fn pending(&self, bot_id: Option<&str>) -> Vec<CourierApprovalPrompt> {
        self.0
            .pending(bot_id)
            .into_iter()
            .map(|prompt| CourierApprovalPrompt {
                owner: prompt.owner.as_ref().map(courier_owner),
                bot_id: prompt.bot_id,
                wait_id: prompt.wait_id,
                tool_call_id: prompt.tool_call_id,
                tool_name: prompt.tool_name,
                summary: prompt.summary,
                authorization_fingerprint: prompt.authorization_fingerprint,
                decision_source: prompt.decision_source.map(|source| source.as_str().to_owned()),
            })
            .collect()
    }

    fn decide(&self, wait_id: &str, answer: BotApprovalAnswer, scope: Option<&str>, source: &str) -> bool {
        // An unknown source must not be recorded as the person's answer.
        let Some(source) = BotApprovalSource::parse(source) else { return false };
        self.0.decide(wait_id, answer.as_str(), scope, Some(source))
    }

    fn on_change(&self, listener: BotApprovalListener) -> BotApprovalUnsubscribe {
        let stop = self.0.on_change(move |bot_id| listener(bot_id));
        Box::new(move || stop.call())
    }
}
