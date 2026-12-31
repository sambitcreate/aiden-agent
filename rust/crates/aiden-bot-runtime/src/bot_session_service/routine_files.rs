//! What became of the requests that were sent in a routine's own conversation
//! (`submissionForRequest` and `canRetryRoutineRequest` with a routine in
//! `main/services/bot-runtime/bot-session-service.ts`).

use aiden_bots::open_work::host_origin::bot_routine_task_id_of;
use aiden_bots::routine_recovery::RoutineClaimCheck;
use aiden_bots::scheduled_routines::{BotRoutineFiled, BotRoutineFiledRequest, BotRoutineSubmissionOutcome};

use super::{BotSessionService, assistant_text, final_answer_text};
use crate::bot_claim_check::check_bot_turn_claims;
use crate::durable_harness::SubmissionRecord;
use crate::harness_host::SessionSlot;
use crate::live_projection::project_bot_transcript;
use crate::pi_session::SavedRequest;

/// It was given up before it asked for a tool, so nothing it did can happen twice.
fn did_nothing(record: &SubmissionRecord) -> bool {
    record.sub_type == "input" && record.status == "unanswered" && !record.tools_started
}

fn outcome_of(request: SavedRequest) -> BotRoutineFiledRequest {
    let SavedRequest { record, answers, run, cut_off, no_update } = request;
    let outcome = match record.status.as_str() {
        "done" => BotRoutineSubmissionOutcome::Completed {
            text: assistant_text(answers.first().and_then(|entry| entry.model.first())),
        },
        "unanswered" if record.reason.as_deref() == Some("aborted") && !cut_off => {
            BotRoutineSubmissionOutcome::Interrupted { settled: true }
        }
        "unanswered" if !cut_off => BotRoutineSubmissionOutcome::Failed {
            error: record.reason.clone().unwrap_or_else(|| "The reply failed.".to_owned()),
            reason: record.reason,
            detail: record.detail.filter(|detail| !detail.trim().is_empty()),
        },
        // Its app closed. The answer is saved before the request is settled.
        _ => final_answer_text(answers).map_or(BotRoutineSubmissionOutcome::Interrupted { settled: false }, |text| {
            BotRoutineSubmissionOutcome::Completed { text }
        }),
    };
    // Which tools came from a connector is not in the file.
    let claims = matches!(outcome, BotRoutineSubmissionOutcome::Completed { .. })
        .then(|| check_bot_turn_claims(&project_bot_transcript(&run), None))
        .flatten()
        .map(|checked| RoutineClaimCheck { step_ids: checked.claim_check.step_ids, tool_names: checked.tool_names });
    BotRoutineFiledRequest { outcome, no_update, claims }
}

impl BotSessionService {
    /// What became of `request_id` if a routine's own conversation of `bot_id` has it. Nothing starts
    /// again. `Err` when they can't be asked now, as while another Aiden has the Bots.
    pub async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        let own = bot_routine_task_id_of(request_id).map(|routine| SessionSlot::of(bot_id, Some(routine)));
        if let Some(own) = &own
            && let Some(submission_id) = self.runs_now(own, request_id).await?
        {
            return Ok(BotRoutineFiled::Running { submission_id });
        }
        match self.request_in_routine_files(bot_id, request_id).await? {
            Ok(Some(request)) => Ok(BotRoutineFiled::Request(outcome_of(request))),
            Ok(None) => Ok(BotRoutineFiled::Nowhere),
            Err(error) => {
                self.inner.report(bot_id, &format!("A routine's saved conversation could not be read: {error}"));
                // Opening a damaged one puts it aside, as the Bot's own: the routine's next run finds a new one.
                if let Some(own) = &own
                    && let Err(error) = self.conversation_in(own).await
                {
                    self.inner.report(bot_id, &error);
                }
                Ok(BotRoutineFiled::Unreadable)
            }
        }
    }

    /// The submission of `request_id` while this open conversation still works on it.
    async fn runs_now(&self, slot: &SessionSlot, request_id: &str) -> Result<Option<String>, String> {
        let inner = &self.inner;
        inner.assert_open(slot.bot_id()).map_err(|error| error.message)?;
        if !inner.host.is_slot_open(slot) {
            return Ok(None);
        }
        let _lane = inner.lane(slot).await;
        let conversation = self.conversation_in(slot).await?;
        inner.settle_cut_off(slot, &conversation, None).await.map_err(|error| error.message)?;
        let record = conversation.submission_by_request(request_id).map_err(|error| error.to_string())?;
        let waits = |record: &SubmissionRecord| matches!(record.status.as_str(), "placed" | "queued");
        Ok(record.filter(waits).map(|record| record.id.to_string()))
    }

    /// Whether a failed routine request may be sent again: it was given up, and it never got as far as
    /// asking for a tool, so nothing it did can happen twice. Anything unknown is `false`.
    pub async fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> bool {
        {
            let _lane = self.inner.lane(&SessionSlot::main(bot_id)).await;
            let Ok(conversation) = self.inner.open(&SessionSlot::main(bot_id)).await else { return false };
            match conversation.submission_by_request(request_id) {
                Ok(Some(record)) => return did_nothing(&record),
                Ok(None) => {}
                Err(_) => return false,
            }
        }
        matches!(self.request_in_routine_files(bot_id, request_id).await, Ok(Ok(Some(filed))) if did_nothing(&filed.record))
    }

    async fn request_in_routine_files(
        &self,
        bot_id: &str,
        request_id: &str,
    ) -> Result<Result<Option<SavedRequest>, String>, String> {
        self.inner.assert_open(bot_id).map_err(|error| error.message)?;
        self.inner.host.request_in_routine_files(bot_id, request_id).await.map_err(|error| error.to_string())
    }
}
