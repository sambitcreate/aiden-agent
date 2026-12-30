//! Requests Electron v0.75.0 sent in a routine's own conversation file. This app sends routines in the
//! Bot's one conversation, so before it sends a request again it also asks those files. Electron itself
//! looks only in the routine's file (`submissionForRequest` in
//! `main/services/bot-runtime/bot-session-service.ts`), so a request in the other place runs twice there.

use super::{
    BotRoutineExecutorPorts, BotRoutineSubmissionOutcome, BotSessionState, ExecError, ExecOutcome, ScheduledRunTrigger,
    is_silent_bot_routine_reply, replayable,
};
use crate::health::{BotRoutineFailure, BotRoutineFailureKind};
use crate::routine_failure::{BotRoutineFailureInput, classify_bot_routine_failure};

const CUT_OFF: &str = "Aiden closed while this routine was running. It was not run again, because it may \
                       already have taken action.";
const UNREADABLE: &str = "Aiden could not read what this routine did before. It was not run again, because it may \
                          already have taken action.";

/// What the routines' own conversation files say about a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutineFiled {
    /// They were read, and none has it.
    Nowhere,
    /// One has it.
    Request(BotRoutineFiledRequest),
    /// None of those that could be read has it, and one that may have it could not be read.
    Unreadable,
}

/// A request as a routine's own conversation file has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineFiledRequest {
    /// How it ended. One that is not settled never goes on here.
    pub outcome: BotRoutineSubmissionOutcome,
    /// The Bot said there was nothing to report (`routine_no_update`).
    pub no_update: bool,
}

/// How the run of a request ends that a routine's own file has. None when no file has it.
pub(super) fn outcome_of_filed_request(
    ports: &dyn BotRoutineExecutorPorts,
    bot_id: &str,
    request_id: &str,
    trigger: &ScheduledRunTrigger,
) -> Result<Option<ExecOutcome>, ExecError> {
    let filed = match ports.filed_request(bot_id, request_id).map_err(ExecError::Uncertain)? {
        BotRoutineFiled::Request(filed) => filed,
        BotRoutineFiled::Nowhere => return Ok(None),
        BotRoutineFiled::Unreadable => return Err(effect_unknown(UNREADABLE)),
    };
    if matches!(ports.state(bot_id).map_err(ExecError::Uncertain)?, BotSessionState::Paused { .. }) {
        if replayable(trigger) {
            return Err(ExecError::Uncertain("This Bot is paused by the person.".into()));
        }
        return Ok(Some(ExecOutcome::quiet("skipped", Some("paused_by_person"))));
    }
    match filed.outcome {
        BotRoutineSubmissionOutcome::Completed { text } if filed.no_update || is_silent_bot_routine_reply(&text) => {
            Ok(Some(ExecOutcome::quiet("silent", None)))
        }
        BotRoutineSubmissionOutcome::Completed { text } => {
            Ok(Some(ExecOutcome { output: text, surface: true, ..ExecOutcome::quiet("success", None) }))
        }
        BotRoutineSubmissionOutcome::Failed { error, reason, detail } => Err(ExecError::Failure {
            failure: classify_bot_routine_failure(BotRoutineFailureInput {
                reason: reason.as_deref(),
                detail: detail.as_deref(),
                ..Default::default()
            }),
            message: detail.unwrap_or(error),
        }),
        BotRoutineSubmissionOutcome::Interrupted { settled: true } => {
            Ok(Some(ExecOutcome::quiet("skipped", Some("bot_paused"))))
        }
        BotRoutineSubmissionOutcome::Interrupted { settled: false } => Err(effect_unknown(CUT_OFF)),
    }
}

/// The run ends here and the person hears why: looking again would find the same.
fn effect_unknown(message: &str) -> ExecError {
    ExecError::Failure {
        message: message.to_owned(),
        failure: BotRoutineFailure {
            kind: BotRoutineFailureKind::Other,
            code: "retry_effect_unknown".into(),
            detail: None,
            tool_name: None,
        },
    }
}
