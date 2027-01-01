//! Going on with an interrupted turn (`resume` in `main/services/bot-runtime/bot-session-service.ts`): how
//! it is asked for, and what is checked before it runs.

use super::sending::unless_stopped;
use super::{BotResumeResult, BotSessionFailure, BotSessionService, ServiceInner, lock};
use crate::bot_resume_operations::BotResumeOperationOptions;
use crate::durable_harness::DurableConversation;
use crate::harness_host::SessionSlot;

impl ServiceInner {
    /// Waits for what an interrupted turn needs to go on. False when the person stopped the Bot meanwhile.
    /// This is before the access is checked, so that a connector that is away is named and not taken for a
    /// changed access, and before the Resume is recorded, so that the same one can be sent again.
    pub(super) async fn ready_to_resume(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        interrupted: Option<&str>,
    ) -> Result<bool, BotSessionFailure> {
        let Some(submission_id) = interrupted else { return Ok(true) };
        // The Resume itself is refused then.
        if self.assert_not_paused(bot_id).is_err() {
            return Ok(true);
        }
        let stop = self.stops_sending(&SessionSlot::main(bot_id), None);
        let ready = async {
            if let Some(connect) = &self.hooks.connect_to_resume {
                connect(bot_id.to_owned()).await?;
            }
            match self.hooks.execution.clone() {
                Some(execution) => execution.prepare_to_resume(bot_id, conversation, submission_id, stop.clone()).await,
                None => Ok(()),
            }
        };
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
    /// Resume an interrupted Bot. With `operation_id`, a repeated action never resumes twice, also
    /// across restarts; a refusal while paused does not use the id up.
    pub async fn resume_with_options(
        &self,
        bot_id: &str,
        operation_id: Option<&str>,
        options: Option<&BotResumeOperationOptions>,
    ) -> Result<BotResumeResult, String> {
        self.try_resume_with_options(bot_id, operation_id, options).await.map_err(|error| error.message)
    }

    /// [`Self::resume_with_options`] with the reason a refusal carries.
    pub async fn try_resume_with_options(
        &self,
        bot_id: &str,
        operation_id: Option<&str>,
        options: Option<&BotResumeOperationOptions>,
    ) -> Result<BotResumeResult, BotSessionFailure> {
        self.try_resume_with_options_automatic(bot_id, operation_id, options, false).await
    }
}
