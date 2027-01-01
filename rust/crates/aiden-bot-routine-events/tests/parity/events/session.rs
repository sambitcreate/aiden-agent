//! The Bot's conversation behind a routine's run.

use super::*;

/// A Bot's session: idle, and answering each message it is sent.
#[derive(Default)]
pub(super) struct Session {
    pub(super) models: Option<ProtectedRoutineClaims>,
    /// Source models the runs were claimed with.
    pub(super) used: Mutex<Vec<String>>,
    pub(super) sent: Mutex<Vec<String>>,
    pub(super) reply: Option<&'static str>,
    /// The routine's own conversation file can't be read.
    pub(super) damaged: bool,
}

impl BotRoutineExecutorPorts for Session {
    fn state(&self, _: BotRoutineSession<'_>) -> Result<BotSessionState, String> {
        Ok(BotSessionState::Idle)
    }
    fn submission_for_request(&self, _: BotRoutineSession<'_>, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn filed_request(&self, _: &str, _: &str) -> Result<BotRoutineFiled, String> {
        Ok(if self.damaged { BotRoutineFiled::Unreadable } else { BotRoutineFiled::Nowhere })
    }
    fn send(&self, _: &str, request: BotRoutineSendRequest, _: &BotAbortSignal) -> BotRoutineSent {
        let mut sent = self.sent.lock().unwrap();
        sent.push(request.request_id);
        Ok(BotRoutineSendResult { submission_id: format!("sub-{}", sent.len()), deduped: false })
    }
    /// Without a reply the turn hangs until the run is cancelled, and is then slow to let go.
    fn await_reply(
        &self,
        _: BotRoutineSession<'_>,
        _: &str,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSubmissionOutcome, String> {
        if let Some(text) = self.reply {
            return Ok(BotRoutineSubmissionOutcome::Completed { text: text.to_owned() });
        }
        while !signal.aborted() {
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(40));
        Err("Routine was cancelled.".to_owned())
    }
    fn mark_silent(&self, _: BotRoutineSession<'_>, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn append_routine_report(&self, _: &str, _: BotRoutineReport) -> Result<(), String> {
        Ok(())
    }
    fn claim_execution(&self, _: &str, input: &BotRoutineExecutionClaimInput) -> Option<Result<String, String>> {
        let claim = self.models.as_ref()?.claim_input(input.clone(), None);
        Some(claim.map_err(|error| error.to_string()).map(|claim| {
            self.used.lock().unwrap().push(claim.primary.binding.source_model_id);
            claim.id
        }))
    }
}
