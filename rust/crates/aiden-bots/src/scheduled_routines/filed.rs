//! Requests that were sent in a routine's own conversation. An earlier version of this app, and Electron
//! before v0.75.0, sent routines in the Bot's one conversation, so before a request is sent again both
//! places are asked. Electron itself looks only in the routine's file (`submissionForRequest` in
//! `main/services/bot-runtime/bot-session-service.ts`), so a request in the other place runs twice there.

use super::{
    BotRoutineExecutorPorts, BotRoutineSession, BotRoutineSubmissionOutcome, BotSessionState, ExecError, ExecOutcome,
    ScheduledRunTrigger, is_silent_bot_routine_reply, replayable, unverified_routine_line,
};
use crate::health::{BotRoutineFailure, BotRoutineFailureKind};
use crate::routine_failure::{BotRoutineFailureInput, classify_bot_routine_failure};
use crate::routine_recovery::RoutineClaimCheck;

const CUT_OFF: &str = "Aiden closed while this routine was running. It was not run again, because it may \
                       already have taken action.";
const UNREADABLE: &str = "Aiden could not read what this routine did before. It was not run again, because it may \
                          already have taken action.";

/// What the routines' own conversation files say about a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutineFiled {
    /// They were read, and none has it.
    Nowhere,
    /// The routine works on it, or will when its turn comes.
    Running {
        /// Its submission in the routine's own conversation.
        submission_id: String,
    },
    /// One has it, and nothing works on it any more.
    Request(BotRoutineFiledRequest),
    /// None of those that could be read has it, and one that may have it could not be read.
    Unreadable,
}

/// A request as a routine's own conversation file has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineFiledRequest {
    /// How it ended. One that is not settled never goes on.
    pub outcome: BotRoutineSubmissionOutcome,
    /// The Bot said there was nothing to report (`routine_no_update`).
    pub no_update: bool,
    /// Steps of the run that failed though the answer says they worked.
    pub claims: Option<RoutineClaimCheck>,
}

/// Where [`look_up`] found a run.
pub(super) enum FiledRun {
    Nowhere,
    /// It goes on under this submission.
    Running {
        submission_id: String,
    },
    Ended(Box<ExecOutcome>),
}

/// What became of the run of a request that was sent in a routine's own conversation.
pub(super) fn look_up(
    ports: &dyn BotRoutineExecutorPorts,
    bot_id: &str,
    request_id: &str,
    trigger: &ScheduledRunTrigger,
    never_sent: bool,
) -> Result<FiledRun, ExecError> {
    match ports.filed_request(bot_id, request_id).map_err(ExecError::Uncertain)? {
        BotRoutineFiled::Nowhere => Ok(FiledRun::Nowhere),
        BotRoutineFiled::Unreadable if never_sent => Ok(FiledRun::Nowhere),
        BotRoutineFiled::Running { submission_id } => Ok(FiledRun::Running { submission_id }),
        BotRoutineFiled::Unreadable => Err(effect_unknown(UNREADABLE)),
        BotRoutineFiled::Request(filed) => {
            outcome_of_filed_request(ports, bot_id, filed, trigger).map(|outcome| FiledRun::Ended(Box::new(outcome)))
        }
    }
}

/// How the run of a request ends that a routine's own file has.
fn outcome_of_filed_request(
    ports: &dyn BotRoutineExecutorPorts,
    bot_id: &str,
    filed: BotRoutineFiledRequest,
    trigger: &ScheduledRunTrigger,
) -> Result<ExecOutcome, ExecError> {
    if matches!(
        ports.state(BotRoutineSession::main(bot_id)).map_err(ExecError::Uncertain)?,
        BotSessionState::Paused { .. }
    ) {
        if replayable(trigger) {
            return Err(ExecError::Uncertain("This Bot is paused by the person.".into()));
        }
        return Ok(ExecOutcome::quiet("skipped", Some("paused_by_person")));
    }
    let claims = filed.claims.filter(|claims| !claims.tool_names.is_empty());
    match filed.outcome {
        BotRoutineSubmissionOutcome::Completed { text }
            if claims.is_none() && (filed.no_update || is_silent_bot_routine_reply(&text)) =>
        {
            Ok(ExecOutcome::quiet("silent", None))
        }
        BotRoutineSubmissionOutcome::Completed { text } => Ok(answered(text, claims)),
        BotRoutineSubmissionOutcome::Failed { error, reason, detail } => Err(ExecError::Failure {
            failure: classify_bot_routine_failure(BotRoutineFailureInput {
                reason: reason.as_deref(),
                detail: detail.as_deref(),
                ..Default::default()
            }),
            message: detail.unwrap_or(error),
        }),
        BotRoutineSubmissionOutcome::Interrupted { settled: true } => {
            Ok(ExecOutcome::quiet("skipped", Some("bot_paused")))
        }
        BotRoutineSubmissionOutcome::Interrupted { settled: false } => Err(effect_unknown(CUT_OFF)),
    }
}

/// The run brought an answer. One that says a failed step worked still reaches the person, with one
/// fixed line that names the step, and counts toward the failure streak.
pub(super) fn answered(text: String, claims: Option<RoutineClaimCheck>) -> ExecOutcome {
    let outcome = ExecOutcome { surface: true, ..ExecOutcome::quiet("success", None) };
    let Some(claims) = claims.filter(|claims| !claims.tool_names.is_empty()) else {
        return ExecOutcome { output: text, ..outcome };
    };
    ExecOutcome {
        output: format!("{text}\n\n{}", unverified_routine_line(&claims.tool_names)),
        failure: Some(BotRoutineFailure {
            kind: BotRoutineFailureKind::ToolError,
            code: "unverified_success".into(),
            detail: None,
            tool_name: claims.tool_names.first().cloned(),
        }),
        claim_check: Some(claims),
        ..outcome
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
