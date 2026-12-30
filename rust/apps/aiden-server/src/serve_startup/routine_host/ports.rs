//! How a routine's run reaches its Bot (`scheduler.setBotPorts` in `packages/cli/src/bots.ts`).

use std::sync::{Arc, Weak};
use std::time::Duration;

use aiden_bot_runtime::bot_message_sessions::block_on_handle;
use aiden_bot_runtime::bot_routine_sessions::{
    BotRoutineSessionHooks, BotSessionServiceRoutinePorts, routine_state_of, stopped_with_run,
};
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::proactive::{BotWaitStore, RoutineNoUpdateTracker, render_active_bot_waits};
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_bots::scheduled_routines::{
    BotRoutineExecutorPorts, BotRoutineFiled, BotRoutineReport, BotRoutineSendError, BotRoutineSendRequest,
    BotRoutineSendResult, BotRoutineSession, BotRoutineSubmissionOutcome, BotSessionState,
};

use super::super::bot::turns::TurnEnd;
use super::CliBots;

/// How soon a cancelled run stops waiting for its Bot.
const CANCEL_CHECK: Duration = Duration::from_millis(25);

/// The shared session ports, with this server's own refusals and its way to cancel a run.
pub(super) struct CliRoutinePorts {
    bots: Weak<CliBots>,
    runtime: tokio::runtime::Handle,
    sessions: BotSessionServiceRoutinePorts,
}

impl CliRoutinePorts {
    pub(super) fn new(
        bots: &Arc<CliBots>,
        runtime: tokio::runtime::Handle,
        notes: BotRoutineNotesStore,
        waits: BotWaitStore,
        no_update: RoutineNoUpdateTracker,
    ) -> Self {
        let (store, spending) = (Arc::clone(&bots.bot_store), Arc::downgrade(bots));
        let hooks = BotRoutineSessionHooks {
            wake_up_allowed: Some(Arc::new(move |bot_id, generation, signal| {
                if signal.aborted() {
                    return Ok(false);
                }
                let current = store.wake_up_generation(bot_id).map_err(|error| error.to_string())?;
                Ok(current.as_deref() == Some(generation.unwrap_or_default()))
            })),
            // Notes that can't be read never stop a routine (bots.ts:776).
            routine_notes: Some(Arc::new(move |bot_id, routine_id| {
                Ok(notes.render(bot_id, routine_id).unwrap_or_default())
            })),
            open_waits: Some(Arc::new(move |bot_id, routine_id| {
                Ok(render_active_bot_waits(&waits.matching_for_routine(bot_id, routine_id).unwrap_or_default()))
            })),
            no_update_tracker: Some(no_update),
            stalls: None,
            spending_stop: Some(Arc::new(move |bot_id, request_id| {
                spending.upgrade()?.spending_refusal(bot_id, Some(request_id)).ok()?
            })),
        };
        let sessions = BotSessionServiceRoutinePorts::new(bots.bot_service.clone(), runtime.clone(), hooks);
        Self { bots: Arc::downgrade(bots), runtime, sessions }
    }

    fn bots(&self) -> Result<Arc<CliBots>, String> {
        self.bots.upgrade().ok_or_else(|| "Aiden is stopping.".to_owned())
    }
}

fn outcome_of(end: TurnEnd) -> BotRoutineSubmissionOutcome {
    match end {
        TurnEnd::Completed { reply } => BotRoutineSubmissionOutcome::Completed { text: reply },
        TurnEnd::Failed { error, reason, detail } => BotRoutineSubmissionOutcome::Failed { error, reason, detail },
        TurnEnd::Interrupted | TurnEnd::Queued => BotRoutineSubmissionOutcome::Interrupted { settled: false },
        TurnEnd::Dismissed => BotRoutineSubmissionOutcome::Interrupted { settled: true },
    }
}

impl BotRoutineExecutorPorts for CliRoutinePorts {
    fn state(&self, session: BotRoutineSession<'_>) -> Result<BotSessionState, String> {
        // Whether its model can be used is asked with the send, which a cancelled run ends.
        let (bots, slot) = (self.bots()?, SessionSlot::from(session));
        let sessions = bots.bot_service.clone();
        let state = block_on_handle(&self.runtime, async move { sessions.routine_state_in(&slot).await })?;
        match routine_state_of(state) {
            BotSessionState::Idle if !bots.has_model(session.bot_id)? => Ok(BotSessionState::NeedsModel),
            state => Ok(state),
        }
    }

    fn submission_for_request(
        &self,
        session: BotRoutineSession<'_>,
        request_id: &str,
    ) -> Result<Option<String>, String> {
        let known = self.sessions.submission_for_request(session, request_id)?;
        if known.is_some() && session.routine_id.is_none() {
            // It may wait since its turn could not start.
            let (bots, bot_id) = (self.bots()?, session.bot_id.to_owned());
            block_on_handle(&self.runtime, async move { bots.answer_queued(&bot_id).await });
        }
        Ok(known)
    }

    fn filed_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        self.sessions.filed_request(bot_id, request_id)
    }

    fn send(
        &self,
        bot_id: &str,
        request: BotRoutineSendRequest,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSendResult, BotRoutineSendError> {
        let bots = self.bots().map_err(BotRoutineSendError::plain)?;
        let taking = {
            let (bots, request_id) = (Arc::clone(&bots), request.request_id.clone());
            let slot = SessionSlot::of(bot_id, request.routine_id.as_deref());
            let run = signal.clone();
            async move { stopped_with_run(&run, |stop| bots.may_take_fire(&slot, &request_id, stop)).await }
        };
        block_on_handle(&self.runtime, taking).map_err(|error| BotRoutineSendError {
            message: error.message,
            reason: error.reason.map(ToOwned::to_owned),
            authority: None,
        })?;
        self.sessions.send(bot_id, request, signal)
    }

    fn await_reply(
        &self,
        session: BotRoutineSession<'_>,
        submission_id: &str,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSubmissionOutcome, String> {
        let bots = self.bots()?;
        let (slot, submission_id, signal) = (SessionSlot::from(session), submission_id.to_owned(), signal.clone());
        block_on_handle(&self.runtime, async move {
            let settled = async {
                if slot.is_main() {
                    bots.settled(slot.bot_id(), &submission_id).await
                } else {
                    bots.routine_settled(&slot, &submission_id).await
                }
            };
            tokio::pin!(settled);
            let mut check = tokio::time::interval(CANCEL_CHECK);
            loop {
                tokio::select! {
                    end = &mut settled => return end.map(outcome_of),
                    _ = check.tick() => {}
                }
                if signal.aborted() {
                    // When the server stops, the turn is kept for later instead.
                    if bots.stopping.is_cancelled() {
                        return Ok(BotRoutineSubmissionOutcome::Interrupted { settled: false });
                    }
                    if slot.is_main() {
                        let keep_waiting = signal.reason() == super::ROUTINE_EDITED;
                        bots.cancel_submission(slot.bot_id(), &submission_id, keep_waiting).await;
                    } else {
                        bots.cancel_routine(&slot, &submission_id).await;
                    }
                    return Ok(BotRoutineSubmissionOutcome::Interrupted { settled: false });
                }
            }
        })
    }

    fn mark_silent(&self, session: BotRoutineSession<'_>, submission_id: &str) -> Result<(), String> {
        self.sessions.mark_silent(session, submission_id)
    }

    fn append_routine_report(&self, bot_id: &str, report: BotRoutineReport) -> Result<(), String> {
        self.sessions.append_routine_report(bot_id, report)
    }

    fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> Result<bool, String> {
        self.sessions.can_retry_routine_request(bot_id, request_id)
    }

    fn routine_notes(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        self.sessions.routine_notes(bot_id, routine_id)
    }

    fn open_waits(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        self.sessions.open_waits(bot_id, routine_id)
    }

    fn consume_no_update(&self, session: BotRoutineSession<'_>, request_id: &str) -> bool {
        self.sessions.consume_no_update(session, request_id)
    }

    fn wake_up_allowed(&self, bot_id: &str, generation: Option<&str>, signal: &BotAbortSignal) -> Result<bool, String> {
        self.sessions.wake_up_allowed(bot_id, generation, signal)
    }

    fn spending_stop(&self, bot_id: &str, request_id: &str) -> Option<String> {
        self.sessions.spending_stop(bot_id, request_id)
    }

    fn hook_cwd(&self, bot_id: &str) -> Option<String> {
        // The folder the Bot's own turns work in.
        self.bots().ok()?.managed_workspace.resolve(bot_id).ok().map(|home| home.home_path)
    }
}
