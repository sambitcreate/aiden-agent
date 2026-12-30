//! One accepted input of a Bot, whichever of its conversations it is in (`inspectLinkedWork`,
//! `readLinkedWorkEvidence` and `stopLinkedWork` of `main/services/bot-runtime/bot-session-service.ts`).
//!
//! Main looks up a routine's input in the chat, where the same number is another message.

use aiden_bots::open_work::host_origin::bot_routine_task_id_of;
use aiden_bots::open_work::stop::{
    BotLinkedInput, BotLinkedWorkEvidence, BotLinkedWorkInspection, BotLinkedWorkStopOutcome,
};

use super::BotSessionService;
use crate::bot_linked_work::{
    LINKED_STOP_DEADLINE, LinkedWorkEvidenceKind, inspect_linked_bot_work, read_linked_bot_work_evidence,
    stop_linked_bot_work,
};
use crate::durable_harness::DurableConversation;
use crate::harness_host::SessionSlot;

impl BotSessionService {
    /// Where `input` is: a routine's own conversation, or the chat, which also has the runs of an older
    /// version. None when neither has it, as after the routine was deleted. Nothing is made for the question.
    async fn linked_conversation(
        &self,
        bot_id: &str,
        input: BotLinkedInput<'_>,
    ) -> Result<Option<(SessionSlot, DurableConversation)>, String> {
        let chat = SessionSlot::main(bot_id);
        let Some(request_id) = input.request_id else {
            let conversation = self.conversation_in(&chat).await?;
            return Ok(Some((chat, conversation)));
        };
        let own = bot_routine_task_id_of(request_id).map(|routine| SessionSlot::of(bot_id, Some(routine)));
        for slot in own.into_iter().chain([chat]) {
            if !slot.is_main() && !self.inner.host.has_session(&slot).map_err(|error| error.to_string())? {
                continue;
            }
            let conversation = self.conversation_in(&slot).await?;
            let record = conversation.submission_by_request(request_id).map_err(|error| error.to_string())?;
            if record.is_some_and(|record| record.id.to_string() == input.submission_id) {
                return Ok(Some((slot, conversation)));
            }
        }
        Ok(None)
    }

    /// Where one accepted input stands. Never resumes anything.
    pub async fn inspect_linked_work(
        &self,
        bot_id: &str,
        input: BotLinkedInput<'_>,
    ) -> Result<BotLinkedWorkInspection, String> {
        let Some((_, conversation)) = self.linked_conversation(bot_id, input).await? else {
            return Ok(BotLinkedWorkInspection::Missing);
        };
        inspect_linked_bot_work(&conversation, input.submission_id).map_err(|error| error.to_string())
    }

    /// The original input or final answer of one accepted input.
    pub async fn read_linked_work_evidence(
        &self,
        bot_id: &str,
        input: BotLinkedInput<'_>,
        kind: LinkedWorkEvidenceKind,
    ) -> Result<Option<BotLinkedWorkEvidence>, String> {
        let Some((_, conversation)) = self.linked_conversation(bot_id, input).await? else { return Ok(None) };
        read_linked_bot_work_evidence(&conversation, input.submission_id, kind).map_err(|error| error.to_string())
    }

    /// Stop one accepted input and nothing else.
    pub async fn stop_linked_work(
        &self,
        bot_id: &str,
        input: BotLinkedInput<'_>,
    ) -> Result<BotLinkedWorkStopOutcome, String> {
        let submission_id = input.submission_id;
        let Some((slot, _)) = self.linked_conversation(bot_id, input).await? else {
            return Ok(BotLinkedWorkStopOutcome::NotRunning);
        };
        let _lane = self.inner.lane(&slot).await;
        let conversation = self.conversation_in(&slot).await?;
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
}
