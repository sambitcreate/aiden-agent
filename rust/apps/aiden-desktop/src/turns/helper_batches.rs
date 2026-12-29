//! The foreground helper batch of each running reply (`chatBatch` in `llm-client.ts`): a steer lets
//! the reply answer while its helpers go on, and their reports come back for one combined answer.
//! Keyed by the run, so one chat's next reply never waits for, or shows, another run's helpers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal, CompletedTurn, TurnAction};
use aiden_chat_orchestration::service::{TurnContinuationHook, UndeliveredSteer};
use aiden_chat_orchestration::unattended_turn::UnattendedTurn;
use aiden_generation_core::contracts::{GenerationOwner, GenerationOwnerKind, StartTurnParams};
use aiden_subagents::chat_batch::{BoxFuture, ChatBatchTurnInfo, FinishTurnAction, SubagentChatBatch};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::subagents_ui::{DesktopSubagentRuntime, reply_token};

/// How a run's helpers hear of the person's guidance.
enum RunHelpers {
    /// They may outlast a steer: the batch asks for the waiting input itself.
    Batch(Arc<SubagentChatBatch>),
    /// A steer stops them, and nothing starts while this says that one still waits.
    Alone(UndeliveredSteer),
}

/// The helpers of the runs that are going on, by stream id.
#[derive(Default)]
pub(crate) struct HelperBatches(Mutex<HashMap<String, RunHelpers>>);

impl HelperBatches {
    fn all(&self) -> MutexGuard<'_, HashMap<String, RunHelpers>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The batch of a run whose helpers may outlast a steer.
    pub(crate) fn of(&self, stream_id: &str) -> Option<Arc<SubagentChatBatch>> {
        match self.all().get(stream_id) {
            Some(RunHelpers::Batch(batch)) => Some(Arc::clone(batch)),
            _ => None,
        }
    }

    /// Runs one `subagent` call's foreground helpers: in the run's batch, or, where it has none,
    /// until they have ended, as `chatBatch ? chatBatch.run(…) : supervisor.execute(params, signal)`
    /// does. Nobody else waits for those, so a stopped run must not end before they are saved.
    pub(crate) async fn run<F>(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        follow_up: bool,
        signal: CancelSignal,
        execute: F,
    ) -> Result<String, String>
    where
        F: FnOnce(CancellationToken, bool) -> BoxFuture<'static, Result<String, String>> + Send + 'static,
    {
        if let Some(batch) = self.of(stream_id) {
            return batch.run(tool_call_id, follow_up, Some(signal), execute).await;
        }
        let (scope, _following) = reply_token(&signal);
        execute(scope, false).await
    }

    /// `pendingUserGuidance`: guidance the model has not read waits in a run without a batch.
    pub(crate) fn guidance_waits(&self, stream_id: &str) -> bool {
        let probe = match self.all().get(stream_id) {
            Some(RunHelpers::Alone(probe)) => Arc::clone(probe),
            _ => return false,
        };
        probe()
    }
}

/// `helperHistory ? new SubagentChatBatch() : undefined`: a run a window attends. A phone's own
/// run, a Bot's, the Assistant's and an unattended one have none.
fn window_attends(owner: &GenerationOwner, params: &StartTurnParams) -> bool {
    let turn = UnattendedTurn::of(&params.extra);
    owner.kind != GenerationOwnerKind::Remote && !turn.bot && !turn.assistant && !turn.windowless()
}

#[async_trait]
impl TurnContinuationHook for DesktopSubagentRuntime {
    fn run_began(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        params: &StartTurnParams,
        undelivered_steer: UndeliveredSteer,
    ) {
        // The run's helpers belong to it, whichever surface started it.
        self.register_turn(&params.chat_id, stream_id, &params.provider_id, &params.model);
        let helpers = if window_attends(owner, params) {
            let batch = SubagentChatBatch::new();
            batch.set_has_queued_input(undelivered_steer);
            RunHelpers::Batch(Arc::new(batch))
        } else {
            RunHelpers::Alone(undelivered_steer)
        };
        self.batches.all().insert(stream_id.to_owned(), helpers);
    }

    /// `if (chatBatch) chatBatch.userInput(); else subagentSupervisor.stopLiveChildrenForGuidance();`
    fn steered(&self, stream_id: &str) {
        match self.batches.of(stream_id) {
            Some(batch) => batch.user_input(),
            None => self.stop_children_for_guidance(stream_id),
        }
    }

    async fn finish_turn(
        &self,
        stream_id: &str,
        turn: &CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        let Some(batch) = self.batches.of(stream_id) else { return Ok(None) };
        let ended =
            ChatBatchTurnInfo { stop_reason: turn.message.stop_reason, tool_results_len: turn.tool_results.len() };
        let action = batch.finish_turn(&ended, Some(signal)).await;
        Ok(action.map(|FinishTurnAction::Continue| TurnAction::Continue))
    }

    fn transform_context(&self, stream_id: &str, messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
        match self.batches.of(stream_id) {
            Some(batch) => batch.context(messages, self.subagent_tools.now_ms() as f64),
            None => messages,
        }
    }

    async fn run_ended(&self, stream_id: &str) {
        let helpers = self.batches.all().remove(stream_id);
        if let Some(RunHelpers::Batch(batch)) = helpers {
            batch.close().await;
        }
        self.generation_settled(stream_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `await supervisor.execute(params, signal)`: the reply goes on once its helpers have ended.
    #[tokio::test]
    async fn a_stopped_run_without_a_batch_waits_until_its_helpers_have_ended() {
        let batches = HelperBatches::default();
        let signal = CancelSignal::new();
        let (stopping, stopped) = tokio::sync::oneshot::channel();
        let (saved, may_end) = tokio::sync::oneshot::channel::<()>();
        let call = batches.run("s-1", "call-1", false, signal.clone(), move |scope, _| {
            Box::pin(async move {
                scope.cancelled().await;
                stopping.send(()).ok();
                may_end.await.ok();
                Ok("Stopped.".to_owned())
            })
        });
        tokio::pin!(call);
        signal.cancel();
        tokio::select! {
            biased;
            early = &mut call => panic!("the call ended before its helpers: {early:?}"),
            stop = stopped => stop.expect("the helpers hear of the Stop"),
        }
        tokio::select! {
            biased;
            early = &mut call => panic!("the call ended before its helpers: {early:?}"),
            () = tokio::task::yield_now() => {}
        }
        saved.send(()).expect("the helpers are still ending");
        assert_eq!(call.await, Ok("Stopped.".to_owned()));
    }
}
