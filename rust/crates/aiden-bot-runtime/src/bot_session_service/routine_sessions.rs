//! A routine's runs in the routine's own conversation, beside the one the Bot has with the person
//! (`routineConversation`, `activeRoutines`, `stopRoutine` and `destroyRoutine` in
//! `main/services/bot-runtime/bot-session-service.ts`).
//!
//! Nobody can press Resume there. So a run that was cut short ends for good, and says so: main leaves
//! it interrupted, and skips every later run of that routine.

use aiden_bots::scheduled_routines::BotRoutineReport;
use serde_json::{Value, json};

use super::{
    BOT_NOTICE_ENTRY_KIND, BotReplyOutcome, BotSessionFailure, BotSessionService, BotSessionState, BotStopOutcome,
    BotStopTarget, Outcome, ServiceInner, lock, unfinished, write_notice,
};
use crate::bot_linked_work::parse_submission_id;
use crate::durable_harness::{DurableConversation, EntryScanOrder, SubmissionRecord};
use crate::harness_host::SessionSlot;

/// What a routine run that can't go on reports.
const CUT_SHORT: &str = "The Bot was interrupted while working on this routine.";
/// How many entries back the end of a run is looked for.
const RECENT_ENTRIES: usize = 200;

/// A routine that runs now in its own conversation (`BotActiveRoutine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotActiveRoutine {
    pub routine_id: String,
    /// What its runs are called.
    pub name: String,
    pub submission_id: String,
    pub request_id: String,
    pub started_at: i64,
}

impl ServiceInner {
    /// The routines of `bot_id` with a turn that is not over.
    pub(super) async fn running_routines(&self, bot_id: &str) -> Vec<SessionSlot> {
        let mut running = Vec::new();
        for slot in self.host.open_routines(bot_id) {
            match self.unfinished(&slot).await {
                Ok(Some(_)) => running.push(slot),
                Ok(None) => {}
                Err(error) => self.report(bot_id, &error.message),
            }
        }
        running
    }

    /// Ends what was cut short in these conversations.
    pub(super) async fn settle_routines(&self, slots: &[SessionSlot]) {
        for slot in slots {
            if let Err(error) = self.settle_routine(slot, None).await {
                self.report(slot.bot_id(), &error.message);
            }
        }
    }

    /// [`Self::settle_cut_off`] in its turn, for a caller that does not have the lane.
    async fn settle_routine(&self, slot: &SessionSlot, cause: Option<&str>) -> Outcome<()> {
        let _lane = self.lane(slot).await;
        let conversation = self.open(slot).await?;
        self.settle_cut_off(slot, &conversation, cause).await
    }

    /// Ends the turn a routine's conversation was cut off in, and what waited behind it. A turn that runs
    /// is left alone. The entry that says so is written first: a run is only taken for stopped by a person
    /// when there is none. `cause` is what stopped it, when that is known.
    pub(super) async fn settle_cut_off(
        &self,
        slot: &SessionSlot,
        conversation: &DurableConversation,
        cause: Option<&str>,
    ) -> Outcome<()> {
        let inspection = self.host.inspect_slot(slot).await.map_err(BotSessionFailure::plain)?;
        let Some(BotSessionState::Interrupted { submission_id }) = unfinished(&inspection) else { return Ok(()) };
        let bot_id = slot.bot_id();
        for id in &inspection.interrupted_submissions {
            let mut notice = json!({ "notice": "interrupted", "submissionId": id });
            if let Some(cause) = cause {
                notice["cause"] = cause.into();
            }
            write_notice(conversation, notice)?;
        }
        // What it cost, and what it asked other Bots for, ends with it. Neither may hold up the next run.
        if let Some(execution) = &self.hooks.execution
            && let Err(error) = execution.before_dismiss(bot_id, conversation).await
        {
            self.report(bot_id, &error.message);
        }
        if let Err(error) = self.settle_dismissed(bot_id, conversation, &submission_id).await {
            self.report(bot_id, &error.message);
        }
        conversation.abort().await.map_err(BotSessionFailure::plain)?;
        if let Some(execution) = &self.hooks.execution {
            execution.dismissed(bot_id, conversation, Some(&submission_id)).await;
        }
        Ok(())
    }

    /// How the run behind `record` ended for good, when it was cut short in a routine's conversation and
    /// not stopped. None when it was not, or while its Bot is paused.
    pub(super) fn cut_short(
        &self,
        slot: &SessionSlot,
        conversation: &DurableConversation,
        record: &SubmissionRecord,
    ) -> Option<BotReplyOutcome> {
        if slot.is_main() || !matches!(self.pause_store.get(slot.bot_id()), Ok(None)) {
            return None;
        }
        let id = record.id.to_string();
        let recent = conversation.entries(EntryScanOrder::Descending, RECENT_ENTRIES, None).ok()?;
        let notices = recent.items.iter().filter(|entry| entry.kind == BOT_NOTICE_ENTRY_KIND);
        let said = notices
            .filter_map(|entry| entry.data.as_ref())
            .find(|data| data["notice"] == "interrupted" && data["submissionId"] == *id)?;
        let cause = said["cause"].as_str().map(str::to_owned);
        Some(BotReplyOutcome::Failed { error: CUT_SHORT.to_owned(), reason: None, detail: cause })
    }

    /// Ends the wait of every input of this Bot that is not accepted yet, in each of its conversations.
    pub(super) fn stop_all_sending(&self, bot_id: &str) {
        let slots: Vec<SessionSlot> =
            lock(&self.sending).keys().filter(|slot| slot.bot_id() == bot_id).cloned().collect();
        slots.iter().for_each(|slot| self.stop_sending(slot));
    }

    /// The request ids of the routine runs that go on beside the Bot's own conversation.
    pub(super) fn routine_requests(&self, bot_id: &str) -> Vec<String> {
        self.active_routines(bot_id).into_iter().map(|run| run.request_id).collect()
    }

    /// The routine runs of `bot_id` that go on now, the oldest first.
    pub(super) fn active_routines(&self, bot_id: &str) -> Vec<BotActiveRoutine> {
        let active = lock(&self.active_routines);
        let mut runs: Vec<_> =
            active.iter().filter(|(slot, _)| slot.bot_id() == bot_id).map(|(_, run)| run.clone()).collect();
        runs.sort_by_key(|run| run.started_at);
        runs
    }

    fn tell_active_routines(&self, bot_id: &str) {
        if let Some(on_active_routines) = &self.hooks.on_active_routines {
            // One at a time, so what is told last is what is true.
            let _telling = lock(&self.telling_routines);
            on_active_routines(bot_id, &self.active_routines(bot_id));
        }
    }

    /// A routine has a new turn in its own conversation.
    fn routine_started(&self, slot: &SessionSlot, run: BotActiveRoutine) {
        {
            let mut active = lock(&self.active_routines);
            active.retain(|(other, _)| other != slot);
            active.push((slot.clone(), run));
        }
        self.tell_active_routines(slot.bot_id());
    }

    /// The turn is over, however it ended. A later one of the same routine is left alone.
    fn routine_ended(&self, slot: &SessionSlot, submission_id: Option<&str>) {
        let ended = {
            let mut active = lock(&self.active_routines);
            let over = |run: &BotActiveRoutine| submission_id.is_none_or(|id| run.submission_id == id);
            let found = active.iter().position(|(other, run)| other == slot && over(run));
            found.map(|at| active.remove(at).1)
        };
        let Some(ended) = ended else { return };
        self.run_access.clear_inputs(slot.bot_id(), &[ended.request_id]);
        self.tell_active_routines(slot.bot_id());
    }

    pub(super) fn forget_active_routines(&self, bot_id: &str) {
        let slots: Vec<SessionSlot> = {
            let active = lock(&self.active_routines);
            active.iter().filter(|(slot, _)| slot.bot_id() == bot_id).map(|(slot, _)| slot.clone()).collect()
        };
        slots.iter().for_each(|slot| self.routine_ended(slot, None));
    }
}

impl BotSessionService {
    /// Follows a routine's new turn to its end, whoever waits for its answer.
    pub(super) fn follow_routine(&self, slot: &SessionSlot, conversation: &DurableConversation, run: BotActiveRoutine) {
        let submission_id = run.submission_id.clone();
        self.inner.routine_started(slot, run);
        let Some(id) = parse_submission_id(&submission_id) else { return };
        let (service, slot, conversation) = (self.downgrade(), slot.clone(), conversation.clone());
        tokio::spawn(async move {
            if let Err(error) = conversation.settled(id).await
                && let Some(service) = service.upgrade()
            {
                service.inner.report(slot.bot_id(), &error.to_string());
            }
            if let Some(service) = service.upgrade() {
                service.inner.routine_ended(&slot, Some(&submission_id));
            }
        });
    }

    /// Open (lazily) and return one of a Bot's conversations.
    pub async fn conversation_in(&self, slot: &SessionSlot) -> Result<DurableConversation, String> {
        self.inner.open(slot).await.map_err(|error| error.message)
    }

    /// [`Self::routine_state`] of any of a Bot's conversations. What cut a routine off is over by then: nobody
    /// resumes it.
    pub async fn routine_state_in(&self, slot: &SessionSlot) -> Result<BotSessionState, String> {
        let state = self.inner.current_state(slot, false).await.map_err(|error| error.message)?;
        if slot.is_main() || !matches!(state, BotSessionState::Interrupted { .. }) {
            return Ok(state);
        }
        self.inner.settle_routine(slot, None).await.map_err(|error| error.message)?;
        self.inner.current_state(slot, false).await.map_err(|error| error.message)
    }

    /// [`Self::submission_for_request`] in any of a Bot's conversations. One that was never used has none,
    /// and is not made for the question.
    pub async fn submission_for_request_in(
        &self,
        slot: &SessionSlot,
        request_id: &str,
    ) -> Result<Option<String>, String> {
        let _lane = self.inner.lane(slot).await;
        if !slot.is_main() && !self.inner.host.has_session(slot).map_err(|error| error.to_string())? {
            return Ok(None);
        }
        let conversation = self.conversation_in(slot).await?;
        let record = conversation.submission_by_request(request_id).map_err(|error| error.to_string())?;
        Ok(record.map(|record| record.id.to_string()))
    }

    /// [`Self::mark_silent_in`] the conversation the Bot has with the person.
    pub async fn mark_silent(&self, bot_id: &str, submission_id: &str) -> Result<(), String> {
        self.mark_silent_in(&SessionSlot::main(bot_id), submission_id).await
    }

    /// Keep a submission's answer for audit but hide it from the chat, preview and unread.
    pub async fn mark_silent_in(&self, slot: &SessionSlot, submission_id: &str) -> Result<(), String> {
        let conversation = self.conversation_in(slot).await?;
        let mut notice = json!({ "notice": "silent", "submissionId": submission_id });
        if let Some(id) = parse_submission_id(submission_id)
            && let Ok(Some(record)) = conversation.submission_by_id(id)
            && let Some(entry_id) = record.entry
        {
            notice["entryId"] = json!(entry_id.to_string());
        }
        self.inner.assert_open(slot.bot_id()).map_err(|error| error.message)?;
        write_notice(&conversation, notice).map_err(|error| error.message)
    }

    /// Atomically consume a durable `routine_no_update` marker for `request_id` (one-shot across restarts).
    pub async fn consume_routine_no_update_in(&self, slot: &SessionSlot, request_id: &str) -> Result<bool, String> {
        let inner = &self.inner;
        if inner.is_deleted(slot.bot_id()) || request_id.is_empty() {
            return Ok(false);
        }
        if !slot.is_main() && !inner.host.has_session(slot).map_err(|error| error.to_string())? {
            return Ok(false);
        }
        let conversation = self.conversation_in(slot).await?;
        crate::bot_proactive_tools::consume_routine_no_update_in_conversation(&conversation, request_id)
    }

    /// [`Self::append_entry`] to any of a Bot's conversations.
    pub async fn append_entry_in(
        &self,
        slot: &SessionSlot,
        kind: &str,
        data: Option<Value>,
        dedup_key: Option<&str>,
    ) -> Result<bool, String> {
        let conversation = self.conversation_in(slot).await?;
        let mut data = data;
        if let Some(key) = dedup_key {
            let entry = data.get_or_insert_with(|| json!({}));
            let Some(entry) = entry.as_object_mut() else {
                return Err("An entry written once needs object data.".to_owned());
            };
            entry.insert("effectId".to_owned(), json!(key));
        }
        self.inner.assert_open(slot.bot_id()).map_err(|error| error.message)?;
        let effect_id = data.as_ref().and_then(|data| data.get("effectId")).and_then(Value::as_str).map(str::to_owned);
        match effect_id {
            Some(id) => conversation.append_entry_for_effect(&id, kind, data).map_err(|e| e.to_string()),
            None => conversation.append_entry(kind, data, Vec::new()).map(|_| true).map_err(|e| e.to_string()),
        }
    }

    /// Write what a routine did into the conversation the Bot has with the person, once a run
    /// (`appendRoutineReport` in `main/services/scheduled-bot-routines-main.ts`).
    pub async fn append_routine_report(&self, bot_id: &str, report: BotRoutineReport) -> Result<(), String> {
        let mut notice = json!({
            "notice": "routine_report",
            "effectId": format!("routine-report:{}", report.run_id),
            "routineId": report.routine_id,
            "routineName": report.routine_name,
            "runId": report.run_id,
            "text": report.text,
        });
        if report.truncated {
            notice["truncated"] = json!(true);
        }
        if !report.unverified_tools.is_empty() {
            notice["unverifiedTools"] = json!(report.unverified_tools);
        }
        notice["at"] = json!(report.at);
        let written = self.append_entry(bot_id, BOT_NOTICE_ENTRY_KIND, Some(notice), None).await?;
        if let (true, Some(on_routine_report)) = (written, &self.inner.hooks.on_routine_report) {
            on_routine_report(bot_id);
        }
        Ok(())
    }

    /// Stop one turn of a routine, and nothing else.
    pub async fn stop_routine_turn(
        &self,
        slot: &SessionSlot,
        submission_id: &str,
    ) -> Result<BotStopOutcome, BotSessionFailure> {
        self.stop_target::<fn()>(slot, BotStopTarget::SubmissionOnly(submission_id), None).await
    }

    /// Stop what a routine does now, as a person's Stop does, and say what its conversation does then
    /// (`stopRoutine`). One that does not run is no longer listed as running.
    pub async fn stop_routine(&self, bot_id: &str, routine_id: &str) -> Result<BotSessionState, BotSessionFailure> {
        let slot = SessionSlot::of(bot_id, Some(routine_id));
        if !self.inner.host.has_session(&slot).map_err(BotSessionFailure::plain)? {
            self.inner.routine_ended(&slot, None);
            return Ok(BotSessionState::Idle);
        }
        self.stop_target::<fn()>(&slot, BotStopTarget::Current, None).await?;
        let state = self.routine_state_in(&slot).await.map_err(BotSessionFailure::plain)?;
        if !matches!(state, BotSessionState::Running { .. }) {
            self.inner.routine_ended(&slot, None);
        }
        Ok(state)
    }

    /// Stop a deleted routine and remove its conversation. A run of it that comes late is refused.
    pub async fn destroy_routine(&self, slot: &SessionSlot) -> Result<(), String> {
        let inner = &self.inner;
        if slot.is_main() {
            return Err("Only a routine's own conversation can be removed.".to_owned());
        }
        inner.stop_sending(slot);
        let _lane = inner.lane(slot).await;
        if inner.is_shut_down() {
            return Err("The Bot runtime is shutting down.".to_owned());
        }
        if !inner.host.has_session(slot).map_err(|error| error.to_string())? && !inner.host.has_folder(slot) {
            return Ok(());
        }
        inner.host.destroy_routine(slot).await.map_err(|error| error.to_string())?;
        inner.routine_ended(slot, None);
        Ok(())
    }

    /// Startup: what a routine was doing when the app closed is over. Nothing runs again.
    pub(super) async fn end_cut_off_routines(&self) -> Result<Vec<SessionSlot>, String> {
        let found = self.inner.host.interrupted_routines().await.map_err(|error| error.to_string())?;
        let slots: Vec<_> = found.iter().map(|cut| SessionSlot::of(&cut.bot_id, Some(&cut.routine_id))).collect();
        self.inner.settle_routines(&slots).await;
        Ok(slots)
    }

    /// Suspend the conversation of a blocked turn (`executionBlocked`). The Bot's own waits for Resume. A
    /// routine's is over.
    pub async fn suspend_for_execution(&self, slot: &SessionSlot, cause: &str) -> Result<(), String> {
        let (inner, bot_id) = (&self.inner, slot.bot_id());
        let timeout = inner.hooks.suspend_timeout_ms.unwrap_or(5_000);
        if let Err(error) = inner.host.suspend_slot(slot, Some(timeout)).await {
            inner.report(bot_id, &error.to_string());
        }
        if inner.is_deleted(bot_id) || inner.is_shut_down() {
            return Ok(());
        }
        if !slot.is_main() {
            if let Err(error) = inner.settle_routine(slot, Some(cause)).await {
                inner.report(bot_id, &error.message);
            }
            return Ok(());
        }
        let _ = inner.host.open(bot_id).await;
        if let Err(error) = inner.publish_current(bot_id).await {
            inner.report(bot_id, &error.message);
        }
        Ok(())
    }

    /// Ends the turn a waiter found cut short in a routine's conversation, and says how it ended.
    pub(super) async fn end_routine_turn(
        &self,
        slot: &SessionSlot,
        submission_id: u64,
    ) -> Result<BotReplyOutcome, String> {
        let settled = BotReplyOutcome::Interrupted { settled: true };
        self.inner.settle_routine(slot, None).await.map_err(|error| error.message)?;
        let conversation = self.conversation_in(slot).await?;
        let record = conversation.submission_by_id(submission_id).map_err(|error| error.to_string())?;
        Ok(record.and_then(|record| self.inner.cut_short(slot, &conversation, &record)).unwrap_or(settled))
    }
}
