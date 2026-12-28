//! What a run's `subagent` tool holds for the run: the helpers that keep working while the person
//! steers the reply, and their reports (`chatBatch` in `llm-client.ts`). One per run, from before
//! its tools are built to its end, whoever owns it.

use std::sync::Arc;

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal, CompletedTurn, TurnAction};
use aiden_generation_core::contracts::{GenerationOwner, StartTurnParams};
use async_trait::async_trait;

use super::{GenerationService, Live, lock};

/// Whether a run holds a steer it has not read yet (`agent.hasUndeliveredSteer()`).
pub type UndeliveredSteer = Arc<dyn Fn() -> bool + Send + Sync>;

/// The host's side of a run's helpers.
#[async_trait]
pub trait TurnContinuationHook: Send + Sync {
    /// A run was admitted; its tools are not built yet.
    fn run_began(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        params: &StartTurnParams,
        undelivered_steer: UndeliveredSteer,
    );

    /// The run accepted a steer (`stopSubagentsForGuidance`).
    fn steered(&self, stream_id: &str);

    /// `finishTurn`: whether the run goes on after a turn without tool calls.
    async fn finish_turn(
        &self,
        stream_id: &str,
        turn: &CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError>;

    /// `prepareRequest`: what one request sees; the transcript keeps `messages`.
    fn transform_context(&self, stream_id: &str, messages: Vec<AgentMessage>) -> Vec<AgentMessage>;

    /// The run ended, or never started.
    async fn run_ended(&self, stream_id: &str);
}

impl Live {
    pub(super) fn steered(&self) {
        if let Some(hook) = &self.continuation {
            hook.steered(&self.stream_id);
        }
    }
}

impl GenerationService {
    pub(super) fn continuation_began(&self, stream_id: &str, owner: &GenerationOwner, params: &StartTurnParams) {
        let Some(hook) = lock(&self.0.turn_continuation).clone() else { return };
        let (service, id) = (Arc::downgrade(&self.0), stream_id.to_owned());
        let undelivered_steer = Arc::new(move || {
            let live = service.upgrade().and_then(|inner| lock(&inner.live).get(&id).cloned());
            live.is_some_and(|live| live.harness.has_undelivered_steer())
        });
        hook.run_began(stream_id, owner, params, undelivered_steer);
    }

    /// Lets the run's helpers go without holding up the run's end. A quit waits for them: what a
    /// stopped helper had done is saved as it stops.
    pub(super) fn continuation_ended(&self, stream_id: &str) {
        let Some(hook) = lock(&self.0.turn_continuation).clone() else { return };
        let stream_id = stream_id.to_owned();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let settling = self.settling();
            runtime.spawn(async move {
                hook.run_ended(&stream_id).await;
                drop(settling);
            });
        }
    }
}
