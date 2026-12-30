//! Stopping a Bot's work (`stopWithOutcome` and the linked-work Stop of
//! `main/services/bot-runtime/bot-session-service.ts`).

use aiden_bots::open_work::stop::{BotLinkedWorkInspection, BotLinkedWorkStopOutcome};

use super::{BotSessionFailure, BotSessionService, BotSessionState, SEND_STOPPED, ServiceInner, lock};
use crate::bot_linked_work::{LINKED_STOP_DEADLINE, inspect_linked_bot_work, stop_linked_bot_work};
use crate::durable_harness::DurableConversation;
use crate::harness_host::SessionSlot;

/// What one Stop is aimed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotStopTarget<'a> {
    /// Whatever runs now, and every message waiting behind it.
    Current,
    /// The same, but only while this submission is the one running.
    Submission(&'a str),
    /// This submission alone. Messages waiting behind it keep their place and run next, and a turn
    /// another input joined is left running.
    SubmissionOnly(&'a str),
}

/// What a Stop did (`BotStopOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotStopOutcome {
    /// The run ended because of this Stop.
    Stopped,
    /// Nothing ran, or the run ended on its own first.
    NotRunning,
    /// Another submission is running.
    SubmissionMismatch,
    /// The turn also answers another input, so it was left running.
    MixedInputs,
    /// The Stop was asked for, but the run did not confirm that it ended.
    Uncertain,
}

impl BotSessionService {
    /// Stop `bot_id`'s current run and withdraw what waits behind it. With `expected_submission_id` a
    /// different running reply is spared. `on_stopped` runs after the run ended and before the settled
    /// state is published. An interrupted turn is left for Resume or Dismiss.
    pub async fn stop_with_options<F>(
        &self,
        bot_id: &str,
        expected_submission_id: Option<&str>,
        on_stopped: Option<F>,
    ) -> Result<bool, String>
    where
        F: FnOnce(),
    {
        self.try_stop_with_options(bot_id, expected_submission_id, on_stopped).await.map_err(|error| error.message)
    }

    /// [`Self::stop_with_options`] with the reason a refusal carries.
    pub async fn try_stop_with_options<F>(
        &self,
        bot_id: &str,
        expected_submission_id: Option<&str>,
        on_stopped: Option<F>,
    ) -> Result<bool, BotSessionFailure>
    where
        F: FnOnce(),
    {
        let target = expected_submission_id.map_or(BotStopTarget::Current, BotStopTarget::Submission);
        Ok(self.stop_target(&SessionSlot::main(bot_id), target, on_stopped).await? == BotStopOutcome::Stopped)
    }

    /// Stop `target` and say what happened.
    pub async fn stop_with_outcome(
        &self,
        bot_id: &str,
        target: BotStopTarget<'_>,
    ) -> Result<BotStopOutcome, BotSessionFailure> {
        self.stop_target::<fn()>(&SessionSlot::main(bot_id), target, None).await
    }

    /// Stop `bot_id`'s current run.
    pub async fn stop(&self, bot_id: &str) -> Result<(), String> {
        let _ = self.stop_with_options::<fn()>(bot_id, None, None).await?;
        Ok(())
    }

    /// Stop one accepted input and nothing else.
    pub async fn stop_linked_work(
        &self,
        bot_id: &str,
        submission_id: &str,
    ) -> Result<BotLinkedWorkStopOutcome, String> {
        let _lane = self.inner.lane(&SessionSlot::main(bot_id)).await;
        let conversation = self.conversation(bot_id).await?;
        let shared = |inputs: &[String]| inputs != [submission_id];
        match inspect_linked_bot_work(&conversation, submission_id).map_err(|error| error.to_string())? {
            BotLinkedWorkInspection::Running { input_submission_ids, .. }
            | BotLinkedWorkInspection::Interrupted { input_submission_ids, .. }
                if shared(&input_submission_ids) =>
            {
                return Ok(BotLinkedWorkStopOutcome::MixedInputs);
            }
            _ => {}
        }
        let peer = self.inner.stop_input_peer_work(bot_id, &conversation, submission_id).await;
        let outcome = stop_linked_bot_work(&conversation, submission_id, LINKED_STOP_DEADLINE).await;
        peer.map(|()| outcome).map_err(|error| error.message)
    }

    pub(super) async fn stop_target<F: FnOnce()>(
        &self,
        slot: &SessionSlot,
        target: BotStopTarget<'_>,
        on_stopped: Option<F>,
    ) -> Result<BotStopOutcome, BotSessionFailure> {
        if target == BotStopTarget::Current {
            self.inner.stop_sending(slot);
        }
        let _lane = self.inner.lane(slot).await;
        let unfinished = self.inner.unfinished(slot).await?;
        let Some(BotSessionState::Running { submission_id }) = unfinished else {
            return Ok(BotStopOutcome::NotRunning);
        };
        if let BotStopTarget::Submission(expected) | BotStopTarget::SubmissionOnly(expected) = target
            && expected != submission_id
        {
            return Ok(BotStopOutcome::SubmissionMismatch);
        }
        let conversation = self.inner.open(slot).await?;
        let only = matches!(target, BotStopTarget::SubmissionOnly(_));
        let running = conversation.running_inputs();
        if only && running.len() > 1 {
            return Ok(BotStopOutcome::MixedInputs);
        }
        // Work for other Bots stops with the turn behind it, and only that turn: what waits behind it
        // may belong to another task.
        let peer = self.inner.stop_running_peer_work(slot.bot_id(), &conversation, &running).await?;
        if only || matches!(peer, Ok(true)) {
            let outcome = stop_only(&conversation, &submission_id).await;
            // A person's Stop goes on: the other Bots' work ended, and this turn is told to. A turn that
            // another input joined since goes on running.
            if outcome != BotStopOutcome::Stopped && (only || outcome == BotStopOutcome::MixedInputs) {
                return Ok(outcome);
            }
        } else {
            conversation.abort().await.map_err(BotSessionFailure::plain)?;
        }
        self.inner.run_stopped(slot, &conversation, &submission_id, on_stopped).await?;
        peer.map(|_| BotStopOutcome::Stopped)
    }
}

impl ServiceInner {
    /// Ends the wait of the inputs that are not accepted yet. A later one is not touched.
    pub(super) fn stop_sending(&self, slot: &SessionSlot) {
        let sending = lock(&self.sending).remove(slot);
        if let Some(sending) = sending {
            sending.abort(SEND_STOPPED);
        }
    }

    /// Tell the host the run ended, then publish what the Bot does now. A message that kept its place
    /// may already be running.
    async fn run_stopped<F: FnOnce()>(
        &self,
        slot: &SessionSlot,
        conversation: &DurableConversation,
        submission_id: &str,
        on_stopped: Option<F>,
    ) -> Result<(), BotSessionFailure> {
        let bot_id = slot.bot_id();
        if let Some(execution) = &self.hooks.execution {
            execution.dismissed(bot_id, conversation, Some(submission_id)).await;
        }
        if let Some(on_stopped) = on_stopped {
            on_stopped();
        }
        if !slot.is_main() {
            return Ok(());
        }
        if let Some(on_stopped) = &self.hooks.on_stopped {
            on_stopped(bot_id);
        }
        self.publish_current(bot_id).await?;
        Ok(())
    }
}

async fn stop_only(conversation: &DurableConversation, submission_id: &str) -> BotStopOutcome {
    match stop_linked_bot_work(conversation, submission_id, LINKED_STOP_DEADLINE).await {
        BotLinkedWorkStopOutcome::Stopped => BotStopOutcome::Stopped,
        BotLinkedWorkStopOutcome::MixedInputs => BotStopOutcome::MixedInputs,
        BotLinkedWorkStopOutcome::Uncertain => BotStopOutcome::Uncertain,
        BotLinkedWorkStopOutcome::AlreadyFinished | BotLinkedWorkStopOutcome::NotRunning => BotStopOutcome::NotRunning,
    }
}
