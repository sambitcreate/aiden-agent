//! How a routine's run reaches its Bot (`scheduler.setBotPorts` in `packages/cli/src/bots.ts`).

use std::sync::{Arc, Weak};
use std::time::Duration;

use aiden_bot_runtime::bot_input_entry::BOT_ROUTINE_INPUT_KIND;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::proactive::{
    BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND, BOT_ROUTINE_NO_UPDATE_ENTRY_KIND, BotWaitStore, RoutineNoUpdateTracker,
    render_active_bot_waits,
};
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_bots::scheduled_routines::{
    BotRoutineExecutorPorts, BotRoutineSendError, BotRoutineSendRequest, BotRoutineSendResult,
    BotRoutineSubmissionOutcome, BotSessionState,
};
use serde_json::{Value, json};

use super::CliBots;
use crate::bot_sessions::{BotInput, NOTICE_KIND, Submission, display_entry};

/// How soon a cancelled run stops waiting for its Bot.
const CANCEL_CHECK: Duration = Duration::from_millis(25);

pub(super) struct CliRoutinePorts {
    pub(super) bots: Weak<CliBots>,
    pub(super) runtime: tokio::runtime::Handle,
    pub(super) notes: BotRoutineNotesStore,
    pub(super) waits: BotWaitStore,
    pub(super) no_update: RoutineNoUpdateTracker,
}

impl CliRoutinePorts {
    fn bots(&self) -> Result<Arc<CliBots>, String> {
        self.bots.upgrade().ok_or_else(|| "Aiden is stopping.".to_owned())
    }
}

fn outcome_of(end: Option<Submission>) -> BotRoutineSubmissionOutcome {
    match end {
        Some(Submission::Completed { reply }) => BotRoutineSubmissionOutcome::Completed { text: reply },
        Some(Submission::Failed { error, model_error }) => BotRoutineSubmissionOutcome::Failed {
            detail: Some(error.clone()),
            error,
            reason: model_error.then(|| "model_error".to_owned()),
        },
        Some(Submission::Interrupted | Submission::Pending { .. }) => {
            BotRoutineSubmissionOutcome::Interrupted { settled: false }
        }
        Some(Submission::Dismissed) | None => BotRoutineSubmissionOutcome::Interrupted { settled: true },
        Some(Submission::Unknown) => BotRoutineSubmissionOutcome::Failed {
            error: "This reply is no longer tracked.".to_owned(),
            reason: None,
            detail: None,
        },
    }
}

impl BotRoutineExecutorPorts for CliRoutinePorts {
    fn state(&self, bot_id: &str) -> Result<BotSessionState, String> {
        let bots = self.bots()?;
        let (running, interrupted) = bots
            .sessions
            .read(bot_id, |session| (session.running().is_some(), session.interrupted().map(ToOwned::to_owned)))?;
        if let Some(pause) = bots.pauses.get(bot_id).map_err(|error| error.to_string())? {
            let by = pause.by.as_str().to_owned();
            return Ok(BotSessionState::Paused { since: pause.since, by, interrupted });
        }
        if let Some(submission_id) = interrupted {
            return Ok(BotSessionState::Interrupted { submission_id });
        }
        if running {
            return Ok(BotSessionState::Running);
        }
        let Some(bot) = bots.get_bot(bot_id)? else { return Err("This Bot no longer exists.".to_owned()) };
        let unbound = |error: String| error.contains("has no bound model");
        let needs_model = bots.resolve_bound_bot_model(bot_id, &bot).err().is_some_and(unbound);
        Ok(if needs_model { BotSessionState::NeedsModel } else { BotSessionState::Idle })
    }

    fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Result<Option<String>, String> {
        let known = self.bots()?.sessions.read(bot_id, |session| session.knows(request_id, true))?;
        Ok(known.then(|| request_id.to_owned()))
    }

    fn send(&self, bot_id: &str, request: BotRoutineSendRequest) -> Result<BotRoutineSendResult, BotRoutineSendError> {
        let bots = self.bots().map_err(BotRoutineSendError::plain)?;
        let mut data = json!({});
        if let Some(origin) = &request.routine_origin {
            data["routineOrigin"] = json!(origin);
        }
        if let Some(timing) = &request.routine_timing {
            data["routineTiming"] = json!(timing);
        }
        if let Some(label) = &request.label {
            data["label"] = json!(label);
        }
        let input = BotInput {
            kind: BOT_ROUTINE_INPUT_KIND.to_owned(),
            data: Some(data),
            ..BotInput::new(&request.text, Some(&request.request_id), bots.clock.now_ms())
        };
        let _on_runtime = self.runtime.enter();
        let sent = bots.accept(bot_id, input, false).map_err(|error| BotRoutineSendError {
            message: error.message,
            reason: error.reason.map(ToOwned::to_owned),
            authority: None,
        })?;
        Ok(BotRoutineSendResult { submission_id: sent.submission_id, deduped: sent.deduped })
    }

    fn await_reply(
        &self,
        bot_id: &str,
        submission_id: &str,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSubmissionOutcome, String> {
        let bots = self.bots()?;
        self.runtime.block_on(async {
            let settled = bots.sessions.settled(bot_id, submission_id);
            tokio::pin!(settled);
            let mut check = tokio::time::interval(CANCEL_CHECK);
            loop {
                tokio::select! {
                    end = &mut settled => return end.map(outcome_of),
                    _ = check.tick() => {}
                }
                if signal.aborted() {
                    // When the server stops, the turn is kept for later instead.
                    if !bots.active_durable_turns.is_stopped() {
                        bots.cancel_submission(bot_id, submission_id);
                    }
                    return Ok(BotRoutineSubmissionOutcome::Interrupted { settled: false });
                }
            }
        })
    }

    fn mark_silent(&self, bot_id: &str, submission_id: &str) -> Result<(), String> {
        let bots = self.bots()?;
        let notice = json!({ "notice": "silent", "submissionId": submission_id });
        let now = bots.clock.now_ms();
        bots.sessions.update(bot_id, |session| {
            session.add_display(display_entry(NOTICE_KIND, notice, now));
            Ok::<_, String>(())
        })?;
        bots.sessions.emit(bot_id);
        Ok(())
    }

    fn routine_notes(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        // Notes that can't be read never stop a routine (bots.ts:776).
        Ok(self.notes.render(bot_id, routine_id).unwrap_or_default())
    }

    fn open_waits(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        let waits = self.waits.matching_for_routine(bot_id, routine_id).unwrap_or_default();
        Ok(render_active_bot_waits(&waits))
    }

    fn consume_no_update(&self, bot_id: &str, request_id: &str) -> bool {
        let tracked = self.no_update.consume(bot_id, request_id);
        let Ok(bots) = self.bots() else { return tracked };
        let now = bots.clock.now_ms();
        let saved = bots.sessions.update(bot_id, |session| {
            let has = |kind: &str| {
                let mut entries = session.entries().iter();
                entries.any(|entry| entry["kind"] == kind && entry["data"]["requestId"] == request_id)
            };
            let marked = has(BOT_ROUTINE_NO_UPDATE_ENTRY_KIND) && !has(BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND);
            if marked {
                let data = json!({ "requestId": request_id });
                session.add_display(display_entry(BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND, data, now));
            }
            Ok::<_, String>(marked)
        });
        saved.unwrap_or(false) || tracked
    }

    fn wake_up_allowed(&self, bot_id: &str, generation: Option<&str>, signal: &BotAbortSignal) -> Result<bool, String> {
        if signal.aborted() {
            return Ok(false);
        }
        let current = self.bots()?.bot_store.wake_up_generation(bot_id).map_err(|error| error.to_string())?;
        Ok(current.as_deref() == Some(generation.unwrap_or_default()))
    }

    fn hook_cwd(&self, bot_id: &str) -> Option<String> {
        let home = self.bots().ok()?.managed_workspace.resolve(bot_id).ok()?;
        serde_json::to_value(home.home_path).ok().as_ref().and_then(Value::as_str).map(ToOwned::to_owned)
    }
}
