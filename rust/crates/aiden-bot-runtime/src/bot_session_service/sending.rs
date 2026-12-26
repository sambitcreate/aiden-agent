//! Ending an input that is not accepted yet. Main passes no signal to what it waits for
//! (`main/services/bot-runtime/bot-session-service.ts` `send`).

use std::future::Future;

use super::{BotResumeResult, BotSessionErrorReason, BotSessionFailure, BotSessionService, ServiceInner, lock};
use crate::durable_harness::DurableConversation;
use crate::error::BotSignal;

/// What `work` ends with, unless the person stops the Bot first.
pub(super) async fn unless_stopped<T>(
    stop: &BotSignal,
    work: impl Future<Output = Result<T, BotSessionFailure>>,
) -> Result<T, BotSessionFailure> {
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(BotSessionFailure::with(BotSessionErrorReason::Unavailable, SEND_STOPPED)),
        done = work => done,
    }
}

/// Why an input was refused when the person stopped the Bot before it was accepted.
pub const SEND_STOPPED: &str = "You stopped this message before it was sent.";

impl ServiceInner {
    /// What stops an input of `bot_id` that is not accepted yet: a Stop of the Bot, or the input's `own`.
    pub(super) fn stops_sending(&self, bot_id: &str, own: Option<BotSignal>) -> BotSignal {
        let stop = lock(&self.sending).entry(bot_id.to_owned()).or_default().clone();
        own.map_or(stop.clone(), |own| BotSignal::any(&[stop, own]))
    }

    /// Waits for what an interrupted turn needs to go on. False when the person stopped the Bot meanwhile.
    /// This is before the access is checked, so that a connector that is away is named and not taken for a
    /// changed access, and before the Resume is recorded, so that the same one can be sent again.
    pub(super) async fn ready_to_resume(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        interrupted: Option<&str>,
    ) -> Result<bool, BotSessionFailure> {
        let (Some(execution), Some(submission_id)) = (self.hooks.execution.clone(), interrupted) else {
            return Ok(true);
        };
        // The Resume itself is refused then.
        if self.assert_not_paused(bot_id).is_err() {
            return Ok(true);
        }
        let stop = self.stops_sending(bot_id, None);
        let ready = execution.prepare_to_resume(bot_id, conversation, submission_id, stop.clone());
        let ready = unless_stopped(&stop, ready).await;
        if stop.aborted() { Ok(false) } else { ready.map(|()| true) }
    }

    /// Checks the Bot's access again before an interrupted turn goes on. A refusal is kept, and shown.
    pub(super) async fn readmit(&self, bot_id: &str) -> Result<Option<BotResumeResult>, BotSessionFailure> {
        let Some(readmit) = &self.hooks.readmit else { return Ok(None) };
        let Err(reason) = readmit(bot_id.to_owned()).await else { return Ok(None) };
        lock(&self.blocked).insert(bot_id.to_owned(), reason.clone());
        self.publish_current(bot_id).await?;
        Ok(Some(BotResumeResult { resumed: false, replayed: false, blocked: Some(reason) }))
    }
}

impl BotSessionService {
    /// What stops an input from now until the Bot has it: a Stop of the Bot, or the input's `own`. A caller
    /// with work of its own before the send takes it first, and gives it to the send as the input's stop.
    pub fn sending_stop(&self, bot_id: &str, own: Option<BotSignal>) -> BotSignal {
        self.inner.stops_sending(bot_id, own)
    }

    /// Does `work` for an input that is about to be sent. A Stop of the Bot or the input's own `stop` ends
    /// it as they end the send.
    ///
    /// # Errors
    /// What `work` fails with, or [`SEND_STOPPED`].
    pub async fn before_sending<T>(
        &self,
        bot_id: &str,
        stop: Option<BotSignal>,
        work: impl Future<Output = Result<T, BotSessionFailure>>,
    ) -> Result<T, BotSessionFailure> {
        unless_stopped(&self.inner.stops_sending(bot_id, stop), work).await
    }

    /// Waits for what a claim for `bot_id` reads, for a caller that claims before it sends. A Stop of the
    /// Bot or `stop` ends the wait.
    ///
    /// # Errors
    /// Why the Bot can't take the input, or [`SEND_STOPPED`].
    pub async fn prepare_claim(
        &self,
        bot_id: &str,
        connector_server_id: Option<String>,
        stop: BotSignal,
    ) -> Result<(), BotSessionFailure> {
        let Some(execution) = self.inner.hooks.execution.clone() else { return Ok(()) };
        let stop = self.inner.stops_sending(bot_id, Some(stop));
        execution.prepare(bot_id, connector_server_id, stop).await
    }
}
