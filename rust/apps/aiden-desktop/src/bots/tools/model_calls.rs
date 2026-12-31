//! Model calls a Bot's tools make for its task: its helpers' and `inspect_image`'s. They wait out a
//! provider's usage limit as the Bot whose budget pays (`bindBotExecutionHelperRuntime` in
//! main/services/bot-runtime/bot-session-main.ts).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_bot_runtime::bot_execution::bot_execution_runtime;
use aiden_bot_runtime::bot_execution_spending::{bot_execution_spending_owner, to_limits_spending_owner};
use aiden_bots::subagent_bot_runtime::{SubagentRuntimeTransform, SubagentStreamSimple};
use aiden_limits::spending_core::SpendingOwner;
use aiden_limits::usage_limit_stream::terminal_message;
use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, EventStream, Model, StopReason};
use aiden_subagents::inference_process::InferenceAssistantMessage;

use crate::bots::spending_gate::tool_request;
use crate::turns::generation::PiRuntime;

const CANCELLED: &str = "The isolated provider request was cancelled.";

/// Ends a request, or its wait, when the call that made it goes away.
struct EndOnDrop(AbortHandle);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Whose spending a call counts toward while a task runs: the task's own owner, which also names the Bot
/// that asked for it. `otherwise` for a call outside a task.
pub(super) fn task_spending_owner(otherwise: &SpendingOwner) -> SpendingOwner {
    bot_execution_runtime()
        .map_or_else(|| otherwise.clone(), |task| to_limits_spending_owner(&bot_execution_spending_owner(task.claim())))
}

/// The Bot whose budget pays `owner`'s calls.
pub(super) fn paying_bot(owner: &SpendingOwner) -> &str {
    let root = owner.budget_scopes.as_ref().and_then(|scopes| scopes.first());
    &root.unwrap_or(&owner.scope).id
}

/// Makes each request of a helper wait, around its isolated worker, so that every try has a worker and a
/// sign-in of its own. The worker sends with the runtime in `sending`.
pub(super) fn waiting_helpers(
    pi: PiRuntime,
    owner: &SpendingOwner,
    name: Option<String>,
    sending: Arc<Mutex<Option<PiRuntime>>>,
) -> SubagentRuntimeTransform {
    let payer = Arc::new((owner.clone(), name));
    Arc::new(move |isolated, _| {
        let (pi, payer, sending) = (pi.clone(), Arc::clone(&payer), Arc::clone(&sending));
        let worker = Arc::clone(&isolated.streams);
        let waiting: SubagentStreamSimple = Arc::new(move |model, context, options| {
            let (pi, payer, model) = (pi.clone(), Arc::clone(&payer), model.clone());
            let (worker, sending) = (Arc::clone(&worker), Arc::clone(&sending));
            let (context, options) = (context.clone(), options.clone());
            Box::pin(async move {
                let handle = tokio::runtime::Handle::current();
                let asked = model.clone();
                let paid_by = Arc::clone(&payer);
                let sent = pi.stream_for_bot(paying_bot(&payer.0), model.clone(), move |runtime| {
                    tool_request(runtime, &paid_by.0, paid_by.1.as_deref())?;
                    *sending.lock().unwrap_or_else(PoisonError::into_inner) = Some(runtime.clone());
                    let answer = worker(&asked, &context, &options);
                    Ok(as_stream(&handle, asked.clone(), answer))
                });
                let answer = match sent {
                    Ok((stream, abort)) => {
                        let _end = EndOnDrop(abort);
                        tokio::task::spawn_blocking(move || stream.result()).await.ok().flatten()
                    }
                    Err(error) => Some(terminal_message(&model, StopReason::Error, &error, 0.0)),
                };
                let answer = answer.unwrap_or_else(|| terminal_message(&model, StopReason::Aborted, CANCELLED, 0.0));
                serde_json::from_value(super::assistant_message_wire_value(&answer)).unwrap_or_else(|_| {
                    let model = serde_json::to_value(&model).unwrap_or_default();
                    InferenceAssistantMessage::error_for_model(&model, "error", "The helper reply could not be read.")
                })
            })
        });
        isolated.with_stream_simple(waiting)
    })
}

/// A worker's answer as the stream the usage-limit wait reads.
fn as_stream(
    handle: &tokio::runtime::Handle,
    model: Model,
    answer: impl Future<Output = InferenceAssistantMessage> + Send + 'static,
) -> (EventStream, AbortHandle) {
    let (events, stream) = std::sync::mpsc::channel();
    let abort = AbortHandle::new();
    let stop = abort.clone();
    handle.spawn(async move {
        let stopped = async {
            while !stop.is_aborted() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        let message = tokio::select! {
            answer = answer => serde_json::to_value(&answer)
                .and_then(serde_json::from_value::<AssistantMessage>)
                .unwrap_or_else(|error| terminal_message(&model, StopReason::Error, &error.to_string(), 0.0)),
            () = stopped => terminal_message(&model, StopReason::Aborted, CANCELLED, 0.0),
        };
        let reason = message.stop_reason;
        let event = match reason {
            StopReason::Error | StopReason::Aborted => AssistantMessageEvent::Error { reason, error: message },
            _ => AssistantMessageEvent::Done { reason, message },
        };
        // The reader is gone when the helper was stopped.
        events.send(event).ok();
    });
    (EventStream::new(stream, abort.clone()), abort)
}
