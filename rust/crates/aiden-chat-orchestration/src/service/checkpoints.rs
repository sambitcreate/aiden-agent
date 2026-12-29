//! What a turn changed in its folder (`capturePreTurnCheckpoint`,
//! `capturePostTurnCheckpointAndPrune` in `llm-client.ts`): recorded once before the turn runs and
//! once after it, for whoever started it. The desktop records it; `aiden serve` does not.
//!
//! A checkpoint that cannot be taken is left out; the turn itself never waits for long or fails
//! because of one.

use std::sync::Arc;
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_json::Value;
use aiden_protocol::GenerationCancellationOrigin;
use async_trait::async_trait;

use super::{GenerationService, lock};

/// How long recording may still take once the app quits or something else waits for the turn.
const HURRIED: Duration = Duration::from_secs(2);
/// How often that is looked at.
const HURRY_POLL: Duration = Duration::from_millis(50);

/// The host's recorder of a turn's files. Dropping one of its futures stops its work.
#[async_trait]
pub trait TurnCheckpoints: Send + Sync {
    /// Records the files before the turn runs. None when there is nothing to record.
    async fn before_turn(&self, chat_id: &str, turn_id: &str) -> Option<Box<dyn OpenTurnCheckpoint>>;
}

/// A turn whose files were recorded before it.
#[async_trait]
pub trait OpenTurnCheckpoint: Send {
    /// Records the files after it and returns the `TurnCheckpointSummaryV1` its reply keeps.
    async fn after_turn(self: Box<Self>) -> Option<Value>;
}

impl GenerationService {
    /// Registers the host's [`TurnCheckpoints`].
    pub fn with_turn_checkpoints(self, checkpoints: Arc<dyn TurnCheckpoints>) -> Self {
        *lock(&self.0.turn_checkpoints) = Some(checkpoints);
        self
    }

    pub(super) async fn checkpoint_before(
        &self,
        chat_id: &str,
        turn_id: &str,
        stop: &CancelSignal,
    ) -> Option<Box<dyn OpenTurnCheckpoint>> {
        let checkpoints = lock(&self.0.turn_checkpoints).clone()?;
        tokio::select! {
            biased;
            () = stop.cancelled() => None,
            open = checkpoints.before_turn(chat_id, turn_id) => open,
        }
    }

    /// The turn is still live meanwhile: its chat takes no new turn, and what the person sends
    /// goes back to their draft when it settles.
    pub(super) async fn checkpoint_after(
        &self,
        stream_id: &str,
        chat_id: &str,
        open: Option<Box<dyn OpenTurnCheckpoint>>,
    ) -> Option<Value> {
        let open = open?;
        tokio::select! {
            biased;
            () = self.recording_is_over(stream_id, chat_id) => None,
            summary = open.after_turn() => summary,
        }
    }

    /// Resolves when the turn's end must not wait any longer: at once for a chat being deleted,
    /// soon when the app quits or the host itself stopped the turn.
    async fn recording_is_over(&self, stream_id: &str, chat_id: &str) {
        let mut hurried = Duration::ZERO;
        while hurried < HURRIED {
            let deleting = lock(&self.0.is_chat_deleting).clone().is_some_and(|probe| probe(chat_id));
            if deleting {
                return;
            }
            let stopped = lock(&self.0.live).get(stream_id).and_then(|live| *lock(&live.cancellation));
            if self.is_quitting() || stopped.is_some_and(|origin| origin != GenerationCancellationOrigin::UserStop) {
                hurried += HURRY_POLL;
            }
            tokio::time::sleep(HURRY_POLL).await;
        }
    }
}
