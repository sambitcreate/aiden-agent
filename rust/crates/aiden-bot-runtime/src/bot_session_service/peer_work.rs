//! Work a turn started for another Bot, or does for one, and what a Stop or Dismiss of that turn does to
//! it (`hasPeerSource` and `onSourceStop` of `main/services/bot-runtime/bot-session-service.ts`).

use std::sync::Arc;

use super::{BotSessionErrorReason, BotSessionFailure, ServiceInner};
use crate::durable_harness::DurableConversation;

const SHARED_STOP: &str = "This peer task shares inputs. Use its linked exchange Stop to preserve the other work.";
const SHARED_DISMISS: &str = "This peer task shares inputs. Its Stop cannot isolate the other work.";

/// The requests between Bots, as a session's Stop needs them. Both may read and write storage.
pub trait BotPeerWork: Send + Sync {
    /// Whether one of these inputs started a request to another Bot, or answers one.
    fn has_source(&self, bot_id: &str, request_ids: &[String]) -> Result<bool, String>;
    /// Stop the requests these inputs started and those that came from them. `false` when there are none.
    fn stop_source(&self, bot_id: &str, request_ids: &[String]) -> Result<bool, String>;
}

impl ServiceInner {
    async fn with_peer_work(
        &self,
        bot_id: &str,
        request_ids: Vec<String>,
        ask: fn(&dyn BotPeerWork, &str, &[String]) -> Result<bool, String>,
    ) -> Result<bool, BotSessionFailure> {
        let Some(work) = self.hooks.peer_work.as_ref().filter(|_| !request_ids.is_empty()).map(Arc::clone) else {
            return Ok(false);
        };
        let bot_id = bot_id.to_owned();
        tokio::task::spawn_blocking(move || ask(work.as_ref(), &bot_id, &request_ids))
            .await
            .map_err(BotSessionFailure::plain)?
            .map_err(BotSessionFailure::plain)
    }

    /// A turn that serves several inputs can't be stopped for one Bot's request alone.
    async fn refuse_shared_peer_turn(
        &self,
        bot_id: &str,
        inputs: usize,
        request_ids: &[String],
        refusal: &str,
    ) -> Result<(), BotSessionFailure> {
        if inputs < 2 {
            return Ok(());
        }
        // Unreadable work between Bots is met again, and reported, by the stop itself.
        match self.with_peer_work(bot_id, request_ids.to_vec(), |w, b, i| w.has_source(b, i)).await {
            Ok(true) => Err(BotSessionFailure::with(BotSessionErrorReason::AccessChanged, refusal)),
            Ok(false) | Err(_) => Ok(()),
        }
    }

    /// Stop what the running turn's `inputs` started for other Bots. `Ok(Ok(true))` when there was
    /// something, and an inner error when it may go on although the turn itself can stop.
    pub(super) async fn stop_running_peer_work(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        inputs: &[u64],
    ) -> Result<Result<bool, BotSessionFailure>, BotSessionFailure> {
        let ids = request_ids(conversation, inputs)?;
        self.refuse_shared_peer_turn(bot_id, inputs.len(), &ids, SHARED_STOP).await?;
        Ok(self.stop_peer_work(bot_id, ids).await.map_err(|error| {
            BotSessionFailure::plain(format!("The work it gave other Bots could not be stopped: {}", error.message))
        }))
    }

    /// The same for the interrupted turn a Dismiss ends.
    pub(super) async fn dismiss_peer_work(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        submission_id: &str,
    ) -> Result<(), BotSessionFailure> {
        if self.hooks.peer_work.is_none() {
            return Ok(());
        }
        let Some(id) = crate::bot_linked_work::parse_submission_id(submission_id) else { return Ok(()) };
        let ids = request_ids(conversation, &[id])?;
        let placed = conversation.placed_inputs().map_err(BotSessionFailure::plain)?;
        self.refuse_shared_peer_turn(bot_id, placed.len().max(1), &ids, SHARED_DISMISS).await?;
        self.stop_peer_work(bot_id, ids).await.map(drop)
    }

    /// Stop what one accepted input started for other Bots.
    pub(super) async fn stop_input_peer_work(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        submission_id: &str,
    ) -> Result<(), BotSessionFailure> {
        let Some(id) = crate::bot_linked_work::parse_submission_id(submission_id) else { return Ok(()) };
        self.stop_peer_work(bot_id, request_ids(conversation, &[id])?).await.map(drop)
    }

    async fn stop_peer_work(&self, bot_id: &str, request_ids: Vec<String>) -> Result<bool, BotSessionFailure> {
        self.with_peer_work(bot_id, request_ids, |work, bot, ids| work.stop_source(bot, ids)).await
    }
}

fn request_ids(conversation: &DurableConversation, inputs: &[u64]) -> Result<Vec<String>, BotSessionFailure> {
    let mut ids = Vec::new();
    for input in inputs {
        let record = conversation.submission_by_id(*input).map_err(BotSessionFailure::plain)?;
        ids.extend(record.filter(|row| row.conversation_id == conversation.id()).and_then(|row| row.request_id));
    }
    Ok(ids)
}
