//! Requests of routines that Electron v0.75.0 sent in the routine's own conversation, not in the Bot's
//! (`submissionForRequest` and `canRetryRoutineRequest` with a routine in
//! `main/services/bot-runtime/bot-session-service.ts`).

use aiden_bots::scheduled_routines::{BotRoutineFiled, BotRoutineFiledRequest, BotRoutineSubmissionOutcome};

use super::{BotSessionService, assistant_text, final_answer_text};
use crate::durable_harness::SubmissionRecord;
use crate::pi_session::SavedRequest;

/// It was given up before it asked for a tool, so nothing it did can happen twice.
fn did_nothing(record: &SubmissionRecord) -> bool {
    record.sub_type == "input" && record.status == "unanswered" && !record.tools_started
}

fn outcome_of(request: SavedRequest) -> BotRoutineFiledRequest {
    let SavedRequest { record, answers, no_update } = request;
    let outcome = match record.status.as_str() {
        "done" => BotRoutineSubmissionOutcome::Completed {
            text: assistant_text(answers.first().and_then(|entry| entry.model.first())),
        },
        "unanswered" if record.reason.as_deref() == Some("aborted") => {
            BotRoutineSubmissionOutcome::Interrupted { settled: true }
        }
        "unanswered" => BotRoutineSubmissionOutcome::Failed {
            error: record.reason.clone().unwrap_or_else(|| "The reply failed.".to_owned()),
            reason: record.reason,
            detail: record.detail.filter(|detail| !detail.trim().is_empty()),
        },
        // The answer is saved before the request is settled.
        _ => final_answer_text(answers).map_or(BotRoutineSubmissionOutcome::Interrupted { settled: false }, |text| {
            BotRoutineSubmissionOutcome::Completed { text }
        }),
    };
    BotRoutineFiledRequest { outcome, no_update }
}

impl BotSessionService {
    /// What became of `request_id` if a routine's own conversation file of `bot_id` has it. The files are
    /// only read: nothing in them goes on. `Err` when they can't be asked now, as while another Aiden has
    /// the Bots.
    pub async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        Ok(match self.request_in_routine_files(bot_id, request_id).await? {
            Ok(Some(request)) => BotRoutineFiled::Request(outcome_of(request)),
            Ok(None) => BotRoutineFiled::Nowhere,
            Err(error) => {
                self.inner.report(bot_id, &format!("A routine's saved conversation could not be read: {error}"));
                BotRoutineFiled::Unreadable
            }
        })
    }

    /// Whether a failed routine request may be sent again: it was given up, and it never got as far as
    /// asking for a tool, so nothing it did can happen twice. Anything unknown is `false`.
    pub async fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> bool {
        {
            let _lane = self.inner.lane(bot_id).await;
            let Ok(conversation) = self.inner.open(bot_id).await else { return false };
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
