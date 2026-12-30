//! The routine executor's [`BotRoutineExecutorPorts`] on the real [`BotSessionService`]
//! (`createBotRoutineExecutor`'s `runtime` in `main/services/scheduled-bot-routines.ts`).

use std::sync::Arc;
use std::time::Duration;

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::open_work::{BotRoutineInputOrigin as IssuedOrigin, issue_bot_routine_input_origin};
use aiden_bots::scheduled_routines::{
    BotRoutineExecutorPorts, BotRoutineFiled, BotRoutineReport, BotRoutineSendError, BotRoutineSendRequest,
    BotRoutineSendResult, BotRoutineSession, BotRoutineSubmissionOutcome, BotSessionState as RoutineSessionState,
};
use tokio::runtime::Handle;

use crate::bot_message_sessions::block_on_handle;
use crate::bot_run_watchdog::BotRunStalls;
use crate::bot_session_service::{BotReplyOutcome, BotSendInput, BotSessionService, BotSessionState};
use crate::error::BotSignal;
use crate::harness_host::SessionSlot;

/// How often a blocked reply wait looks at the routine's own abort signal.
const ABORT_POLL: Duration = Duration::from_millis(20);

/// Does `work` for a routine's run with a stop that fires when the run is cancelled.
pub async fn stopped_with_run<F: Future>(run: &BotAbortSignal, work: impl FnOnce(BotSignal) -> F) -> F::Output {
    let stop = BotSignal::new();
    let work = work(stop.clone());
    tokio::pin!(work);
    let cancelled = async {
        while !run.aborted() {
            tokio::time::sleep(ABORT_POLL).await;
        }
    };
    tokio::select! {
        done = &mut work => return done,
        () = cancelled => stop.abort(run.reason()),
    }
    work.await
}

/// What a routine needs that the session service does not own. Each one left out keeps the refusal a
/// host that can't tell must give.
#[derive(Clone, Default)]
#[allow(clippy::type_complexity)]
pub struct BotRoutineSessionHooks {
    /// Whether the Bot's wake-up generation still matches (`botStore.wakeUpGeneration`).
    pub wake_up_allowed: Option<Arc<dyn Fn(&str, Option<&str>, &BotAbortSignal) -> Result<bool, String> + Send + Sync>>,
    /// The routine's saved notes.
    pub routine_notes: Option<Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>>,
    /// Open async waits rendered for this routine run.
    pub open_waits: Option<Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>>,
    /// In-memory `routine_no_update` tracker checked before falling back to durable session entries.
    pub no_update_tracker: Option<aiden_bots::proactive::RoutineNoUpdateTracker>,
    /// Which submissions the stuck-run watchdog stopped.
    pub stalls: Option<BotRunStalls>,
    /// Why spending ended this request, if it did.
    pub spending_stop: Option<Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>>,
}

/// [`BotRoutineExecutorPorts`] over [`BotSessionService`].
#[derive(Clone)]
pub struct BotSessionServiceRoutinePorts {
    service: BotSessionService,
    handle: Handle,
    hooks: BotRoutineSessionHooks,
}

impl BotSessionServiceRoutinePorts {
    /// Wrap the service and the tokio [`Handle`] its work runs on.
    pub fn new(service: BotSessionService, handle: Handle, hooks: BotRoutineSessionHooks) -> Self {
        Self { service, handle, hooks }
    }
}

/// A Bot's state as a routine sees it.
pub fn routine_state_of(state: BotSessionState) -> RoutineSessionState {
    match state {
        // A model that cannot be used now is refused by the send, which says why.
        BotSessionState::Idle | BotSessionState::ModelError { .. } => RoutineSessionState::Idle,
        BotSessionState::NeedsModel => RoutineSessionState::NeedsModel,
        BotSessionState::Running { .. } => RoutineSessionState::Running,
        BotSessionState::Interrupted { submission_id } => RoutineSessionState::Interrupted { submission_id },
        BotSessionState::Paused { since, by, interrupted } => RoutineSessionState::Paused { since, by, interrupted },
    }
}

impl BotRoutineExecutorPorts for BotSessionServiceRoutinePorts {
    fn state(&self, session: BotRoutineSession<'_>) -> Result<RoutineSessionState, String> {
        let (service, slot) = (self.service.clone(), SessionSlot::from(session));
        let state = block_on_handle(&self.handle, async move {
            // The state of the Bot's own conversation also says whether its model can be used.
            if slot.is_main() { service.state(slot.bot_id()).await } else { service.routine_state_in(&slot).await }
        });
        state.map(routine_state_of)
    }

    fn submission_for_request(
        &self,
        session: BotRoutineSession<'_>,
        request_id: &str,
    ) -> Result<Option<String>, String> {
        let (service, slot, request_id) = (self.service.clone(), SessionSlot::from(session), request_id.to_owned());
        block_on_handle(&self.handle, async move { service.submission_for_request_in(&slot, &request_id).await })
    }

    fn filed_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        let (service, bot_id, request_id) = (self.service.clone(), bot_id.to_owned(), request_id.to_owned());
        block_on_handle(&self.handle, async move { service.filed_routine_request(&bot_id, &request_id).await })
    }

    fn send(
        &self,
        bot_id: &str,
        request: BotRoutineSendRequest,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSendResult, BotRoutineSendError> {
        let mut input = BotSendInput::new(request.text);
        input.request_id = Some(request.request_id);
        input.if_not_interrupted = request.if_not_interrupted;
        input.routine_label = request.label;
        input.routine_id = request.routine_id;
        // The executor is the host: it built this origin from the stored routine.
        input.routine_origin = request.routine_origin.map(|origin| {
            issue_bot_routine_input_origin(IssuedOrigin {
                version: u32::from(origin.version),
                bot_id: origin.bot_id,
                routine_id: origin.routine_id,
                run_id: origin.run_id,
                kind: origin.kind,
                model_authored_prompt: origin.model_authored_prompt,
            })
        });
        let (service, bot_id, run) = (self.service.clone(), bot_id.to_owned(), signal.clone());
        let sent = block_on_handle(&self.handle, async move {
            stopped_with_run(&run, |stop| service.try_send(&bot_id, BotSendInput { stop: Some(stop), ..input })).await
        });
        sent.map(|sent| BotRoutineSendResult { submission_id: sent.submission_id, deduped: sent.deduped }).map_err(
            |error| BotRoutineSendError {
                message: error.message,
                reason: error.reason.map(|reason| reason.as_str().to_owned()),
                authority: error.authority,
            },
        )
    }

    fn await_reply(
        &self,
        session: BotRoutineSession<'_>,
        submission_id: &str,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSubmissionOutcome, String> {
        let (service, slot, submission_id) =
            (self.service.clone(), SessionSlot::from(session), submission_id.to_owned());
        let routine = signal.clone();
        let outcome = block_on_handle(&self.handle, async move {
            let waiting = BotSignal::new();
            let cancelled = async {
                while !routine.aborted() {
                    tokio::time::sleep(ABORT_POLL).await;
                }
            };
            tokio::select! {
                outcome = service.reply_outcome_in(&slot, &submission_id, waiting) => outcome,
                () = cancelled => Err("Routine was cancelled.".to_owned()),
            }
        })?;
        Ok(match outcome {
            BotReplyOutcome::Completed { text } => BotRoutineSubmissionOutcome::Completed { text },
            BotReplyOutcome::Failed { error, reason, detail } => {
                BotRoutineSubmissionOutcome::Failed { error, reason, detail }
            }
            BotReplyOutcome::Interrupted { settled } => BotRoutineSubmissionOutcome::Interrupted { settled },
        })
    }

    fn mark_silent(&self, session: BotRoutineSession<'_>, submission_id: &str) -> Result<(), String> {
        let (service, slot, submission_id) =
            (self.service.clone(), SessionSlot::from(session), submission_id.to_owned());
        block_on_handle(&self.handle, async move { service.mark_silent_in(&slot, &submission_id).await })
    }

    fn append_routine_report(&self, bot_id: &str, report: BotRoutineReport) -> Result<(), String> {
        let (service, bot_id) = (self.service.clone(), bot_id.to_owned());
        block_on_handle(&self.handle, async move { service.append_routine_report(&bot_id, report).await })
    }

    fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> Result<bool, String> {
        let (service, bot_id, request_id) = (self.service.clone(), bot_id.to_owned(), request_id.to_owned());
        Ok(block_on_handle(&self.handle, async move { service.can_retry_routine_request(&bot_id, &request_id).await }))
    }

    fn routine_notes(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        self.hooks.routine_notes.as_ref().map_or_else(|| Ok(String::new()), |notes| notes(bot_id, routine_id))
    }

    fn open_waits(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        self.hooks.open_waits.as_ref().map_or_else(|| Ok(String::new()), |waits| waits(bot_id, routine_id))
    }

    fn consume_no_update(&self, session: BotRoutineSession<'_>, request_id: &str) -> bool {
        let in_memory = self.hooks.no_update_tracker.as_ref().is_some_and(|t| t.consume(session.bot_id, request_id));
        let (service, slot, request_id) = (self.service.clone(), SessionSlot::from(session), request_id.to_owned());
        let persisted =
            block_on_handle(
                &self.handle,
                async move { service.consume_routine_no_update_in(&slot, &request_id).await },
            )
            .unwrap_or(false);
        in_memory || persisted
    }

    fn wake_up_allowed(&self, bot_id: &str, generation: Option<&str>, signal: &BotAbortSignal) -> Result<bool, String> {
        self.hooks.wake_up_allowed.as_ref().map_or(Ok(false), |allowed| allowed(bot_id, generation, signal))
    }

    fn consume_stall(&self, session: BotRoutineSession<'_>, submission_id: &str) -> bool {
        let Some(stalls) = self.hooks.stalls.clone() else { return false };
        let (run, submission_id) = (SessionSlot::from(session).run_key(), submission_id.to_owned());
        block_on_handle(&self.handle, async move { stalls.consume(&run, &submission_id).await })
    }

    fn spending_stop(&self, bot_id: &str, request_id: &str) -> Option<String> {
        self.hooks.spending_stop.as_ref().and_then(|stop| stop(bot_id, request_id))
    }
}
