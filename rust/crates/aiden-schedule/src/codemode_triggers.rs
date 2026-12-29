//! Zero-token codemode watches (`main/services/scheduled-task-triggers.ts`): each enabled watch has
//! its own timer (15 seconds or more), a quiet check commits its JSON state at once, and a check
//! that wakes the model commits its state and `{ done: true }` only after the run was delivered.
//!
//! A wake is limited like every other trigger: one run every 5 minutes, 48 a day, one per event id.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::utf16_prefix;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::codemode::{ScheduledCodemodeEventInput, ScheduledCodemodeOutcome};
use crate::failure_text::mask_failure_text;
use crate::link_trigger::merge_link_batches;
use crate::mcp_push::McpPushEventEnvelope;
use crate::trigger::{
    CODEMODE_MAX_EVERY_SECONDS, CODEMODE_MIN_EVERY_MINUTES, CODEMODE_MIN_EVERY_SECONDS, ScheduledTaskTrigger,
    ScheduledTaskWatchSource, TRIGGER_EVENT_TEXT_CHARS, TRIGGER_MIN_GAP_MS, TRIGGER_PER_DAY_LIMIT,
};
use crate::trigger_book::{
    CodemodeStateCommit, DayCount, Mutation, TASK_TRIGGER_PAYLOAD_CHARS, TaskTriggerRoutine, WatchState,
};
use crate::triggers_runtime::{
    Inner, TriggerEvent, WATCH_FAILURES_BEFORE_PAUSE, WatchCheckOutcome, guard, schedule_later,
};
use crate::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};

pub(crate) fn day_key(now_ms: u64, time_zone: &str) -> String {
    let secs = (now_ms / 1_000) as i64;
    crate::tz::to_local_datetime(time_zone, secs)
        .or_else(|| crate::tz::to_local_datetime("UTC", secs))
        .map(|local| format!("{:04}-{:02}-{:02}", local.year(), u8::from(local.month()), local.day()))
        .unwrap_or_default()
}

pub(crate) fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

pub(crate) fn combine_held(link: bool, older: &str, newer: Option<&str>) -> String {
    let combined = match newer {
        Some(newer) if link => merge_link_batches(older, newer, TASK_TRIGGER_PAYLOAD_CHARS),
        Some(newer) => format!("{newer}\n\nAn earlier change that wasn't delivered yet:\n{older}"),
        None => older.to_owned(),
    };
    combined.chars().take(TASK_TRIGGER_PAYLOAD_CHARS).collect()
}

pub(crate) fn watch_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Compute the polling interval in milliseconds for a codemode watch trigger.
pub fn codemode_watch_interval_ms(trigger: &ScheduledTaskTrigger) -> Option<u64> {
    let ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Codemode { .. },
        every_minutes,
        every_seconds,
        ..
    } = trigger
    else {
        return None;
    };
    if let Some(secs) = every_seconds {
        let clamped = (*secs).clamp(CODEMODE_MIN_EVERY_SECONDS, CODEMODE_MAX_EVERY_SECONDS);
        Some(u64::from(clamped) * 1_000)
    } else {
        let clamped = (*every_minutes).max(CODEMODE_MIN_EVERY_MINUTES);
        Some(u64::from(clamped) * 60_000)
    }
}

/// Whether a wake run actually delivered (`success` or `silent`).
pub fn wake_delivered(run: Option<&ScheduledRun>) -> bool {
    matches!(run.map(|r| r.result), Some(ScheduledRunResult::Success | ScheduledRunResult::Silent))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

/// Format a codemode wake outcome into bounded event payload text (`<= 24,000` chars).
pub fn format_codemode_wake_payload(outcome: &ScheduledCodemodeOutcome) -> Option<String> {
    let ScheduledCodemodeOutcome::Ok { woke: true, wake_prompt, wake_summary, .. } = outcome else {
        return None;
    };
    let text = wake_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| wake_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("Codemode check requested a wake.");
    Some(truncate_chars(text, TRIGGER_EVENT_TEXT_CHARS))
}

/// Format an [`McpPushEventEnvelope`] into bounded event payload text (`<= 24,000` chars).
pub fn format_mcp_event_payload(envelope: &McpPushEventEnvelope) -> String {
    let mut header = vec![format!("MCP push event: {}", envelope.method), format!("Server: {}", envelope.server_id)];
    if let Some(uri) = &envelope.resource_uri {
        header.push(format!("Resource: {uri}"));
    }
    let body = serde_json::to_string_pretty(&envelope.data).unwrap_or_else(|_| "{}".to_owned());
    truncate_chars(&format!("{}\n\n{body}", header.join("\n")), TRIGGER_EVENT_TEXT_CHARS)
}

/// Event ids a wake keeps for de-duplication.
const WAKE_SEEN_EVENT_IDS: usize = 64;

/// One zero-token check for the host to run (`ScheduledTaskCodemodeRunParams`).
#[derive(Debug, Clone)]
pub struct CodemodeCheckRequest {
    pub task: ScheduledTask,
    pub code: String,
    pub args: Option<Value>,
    pub state: Option<Value>,
    pub runs: u64,
    /// The MCP event a filter script judges.
    pub event: Option<ScheduledCodemodeEventInput>,
}

/// Why a task is over (`completeTask(taskId, reason)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCompletion {
    Expired,
    Done,
}

impl TaskCompletion {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Done => "done",
        }
    }
}

struct Flight {
    /// `None` until the task was read.
    revision: Option<u64>,
    abort: watch::Sender<bool>,
}

/// The armed timers and the checks under way.
#[derive(Default)]
pub(crate) struct CodemodeWatches {
    /// Task id -> (what it was armed for, which arming it is).
    timers: Mutex<HashMap<String, (String, u64)>>,
    in_flight: Mutex<HashMap<String, Flight>>,
    arms: AtomicU64,
    attempts: AtomicU64,
}

impl CodemodeWatches {
    pub(crate) fn stop(&self) {
        guard(&self.timers).clear();
        for flight in guard(&self.in_flight).values() {
            flight.abort.send_replace(true);
        }
    }
}

/// What a check looks at and may do about it. A run changes the rest of a task's record, so
/// `updatedAt` can't say whether a person edited the task while it was checked.
pub fn watch_definition(task: &ScheduledTask) -> serde_json::Value {
    serde_json::json!([
        task.trigger,
        task.codemode_binding.as_ref().map(|binding| &binding.digest),
        task.prompt,
        task.expires_at,
        task.workspace_id,
        task.permission,
        task.provider_id,
        task.model,
        task.mcp_server_ids,
    ])
}

/// How a wake went (`deliverTransactionalWake`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WakeDelivery {
    pub delivered: bool,
    /// The task was deleted, paused, turned off or lost its trigger.
    pub ineligible: bool,
}

/// A check that went well, to be written down.
pub(crate) struct SettledCheck {
    /// [`watch_definition`] of the task as it was checked.
    pub checked: serde_json::Value,
    pub revision: u64,
    pub epoch: u64,
    pub checked_at: u64,
    pub next_check_at: Option<u64>,
    pub woke: bool,
    pub done: bool,
    pub commit: CodemodeStateCommit,
}

struct GateBefore {
    last_run_at: Option<u64>,
    day: Option<DayCount>,
}

/// Resolves once the work was told to stop.
pub(crate) async fn aborted(signal: &mut watch::Receiver<bool>) {
    // A dropped sender means nothing can stop the work any more.
    if signal.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

impl Inner {
    fn is_codemode_watch(routine: &TaskTriggerRoutine) -> bool {
        matches!(
            routine.task.trigger,
            Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. })
        )
    }

    /// `completeTask(..).catch(onError)`, for the task as it was at `updated_at`: an edit made since
    /// then keeps the task on. Answers whether the task is over.
    pub(crate) async fn complete(&self, task_id: &str, reason: TaskCompletion, updated_at: i64) -> bool {
        match self.deps.complete_task(task_id, reason, updated_at).await {
            Ok(over) => over,
            Err(error) => {
                self.deps.on_error(&error);
                false
            }
        }
    }

    /// `armCodemodeWatch`: one timer per watch, replaced when its revision or time changed.
    fn arm_codemode_watch(self: &Arc<Self>, routine: &TaskTriggerRoutine) {
        let Some(every) = routine.task.trigger.as_ref().and_then(codemode_watch_interval_ms) else { return };
        if self.is_stopped() {
            return;
        }
        let now = self.deps.now_ms();
        let at = routine.watch.as_ref().and_then(|watch| watch.next_check_at).unwrap_or(now + every);
        let key = format!("{}@{at}", routine.revision);
        let arm = {
            let mut timers = guard(&self.codemode.timers);
            if timers.get(&routine.id).is_some_and(|(armed, _)| *armed == key) {
                return;
            }
            let arm = self.codemode.arms.fetch_add(1, Ordering::SeqCst);
            timers.insert(routine.id.clone(), (key, arm));
            arm
        };
        let id = routine.id.clone();
        schedule_later(self, at.saturating_sub(now), move |inner| async move {
            {
                let mut timers = guard(&inner.codemode.timers);
                if timers.get(&id).is_none_or(|(_, current)| *current != arm) {
                    return;
                }
                timers.remove(&id);
            }
            inner.check_codemode_watch(&id).await;
        });
    }

    /// `rearmCodemodeWatches`: finish what expired, stop checks of what changed, arm the rest.
    pub(crate) async fn rearm_codemode_watches(self: &Arc<Self>, epoch: u64) -> Result<(), String> {
        let active = self.store.active_codemode_watches().await?;
        if !self.is_live(epoch) {
            return Ok(());
        }
        let now = self.deps.now_ms();
        let mut wanted = HashMap::new();
        for routine in active {
            if routine.task.expires_at.is_some_and(|at| i64::try_from(now).unwrap_or(i64::MAX) >= at) {
                self.complete(&routine.id, TaskCompletion::Expired, routine.task.updated_at).await;
                self.deps.changed(&routine.id);
                continue;
            }
            wanted.insert(routine.id.clone(), routine);
        }
        if !self.is_live(epoch) {
            return Ok(());
        }
        let busy: Vec<String> = {
            let in_flight = guard(&self.codemode.in_flight);
            for (id, flight) in in_flight.iter() {
                let same = wanted
                    .get(id)
                    .is_some_and(|routine| flight.revision.is_none_or(|revision| revision == routine.revision));
                if !same {
                    flight.abort.send_replace(true);
                }
            }
            in_flight.keys().cloned().collect()
        };
        guard(&self.codemode.timers).retain(|id, _| wanted.contains_key(id));
        for (id, routine) in &wanted {
            if !busy.contains(id) {
                self.arm_codemode_watch(routine);
            }
        }
        Ok(())
    }

    /// One check of a codemode watch now; it arms the next one when it ends.
    pub(crate) async fn check_codemode_watch(self: &Arc<Self>, task_id: &str) -> WatchCheckOutcome {
        let epoch = self.epoch();
        let (abort, mut signal) = watch::channel(false);
        {
            let mut in_flight = guard(&self.codemode.in_flight);
            if self.is_stopped() || in_flight.contains_key(task_id) {
                return WatchCheckOutcome::Skipped;
            }
            in_flight.insert(task_id.to_owned(), Flight { revision: None, abort });
        }
        let flight = InFlight { watches: Arc::clone(&self.codemode), task_id: task_id.to_owned() };
        let mut over = false;
        let checked = self.perform_codemode_check(task_id, epoch, &mut signal, &mut over).await;
        drop(flight);
        if !over && self.is_live(epoch) {
            self.arm_after_check(task_id, epoch).await;
        }
        checked.unwrap_or_else(|error| {
            self.deps.on_error(&error);
            WatchCheckOutcome::Skipped
        })
    }

    async fn arm_after_check(self: &Arc<Self>, task_id: &str, epoch: u64) {
        let Some(fresh) = self.store.list(task_id).await else { return };
        if !self.is_live(epoch) || !fresh.enabled || !Self::is_codemode_watch(&fresh) {
            return;
        }
        let now = i64::try_from(self.deps.now_ms()).unwrap_or(i64::MAX);
        if fresh.task.expires_at.is_some_and(|at| now >= at) {
            self.complete(task_id, TaskCompletion::Expired, fresh.task.updated_at).await;
            self.deps.changed(task_id);
        } else {
            self.arm_codemode_watch(&fresh);
        }
    }

    async fn perform_codemode_check(
        self: &Arc<Self>,
        task_id: &str,
        epoch: u64,
        signal: &mut watch::Receiver<bool>,
        over: &mut bool,
    ) -> Result<WatchCheckOutcome, String> {
        let Some(routine) = self.store.list(task_id).await else { return Ok(WatchCheckOutcome::Skipped) };
        let Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, args }, .. }) =
            routine.task.trigger.clone()
        else {
            return Ok(WatchCheckOutcome::Skipped);
        };
        if !self.is_live(epoch) || !routine.enabled {
            return Ok(WatchCheckOutcome::Skipped);
        }
        if let Some(flight) = guard(&self.codemode.in_flight).get_mut(task_id) {
            flight.revision = Some(routine.revision);
        }
        let revision = routine.revision;
        let every = routine.task.trigger.as_ref().and_then(codemode_watch_interval_ms).unwrap_or(60_000);
        let checked_at = self.deps.now_ms();
        let next_check_at = checked_at + every;
        if !self.deps.is_active() {
            self.store.postpone_check(task_id, revision, next_check_at).await?;
            return Ok(WatchCheckOutcome::Skipped);
        }
        // The task's deadline comes before any check.
        if routine.task.expires_at.is_some_and(|at| i64::try_from(checked_at).unwrap_or(i64::MAX) >= at) {
            *over = self.complete(task_id, TaskCompletion::Expired, routine.task.updated_at).await;
            self.deps.changed(task_id);
            return Ok(WatchCheckOutcome::Skipped);
        }
        let request = CodemodeCheckRequest {
            task: routine.task.clone(),
            code,
            args,
            state: routine.codemode_state.clone(),
            runs: routine.codemode_runs.unwrap_or(0),
            event: None,
        };
        let outcome = tokio::select! {
            biased;
            () = aborted(signal) => return Ok(WatchCheckOutcome::Skipped),
            outcome = self.deps.run_codemode(request) => outcome,
        };
        if !self.is_live(epoch) || *signal.borrow() || !self.deps.is_active() {
            return Ok(WatchCheckOutcome::Skipped);
        }
        let payload = format_codemode_wake_payload(&outcome);
        let (state, done, logs) = match outcome {
            ScheduledCodemodeOutcome::Err { unavailable: true, .. } => {
                // The check could not run here right now: that is not a failed check.
                self.store.postpone_check(task_id, revision, next_check_at).await?;
                self.deps.changed(task_id);
                return Ok(WatchCheckOutcome::Skipped);
            }
            ScheduledCodemodeOutcome::Err { error, logs, .. } => {
                let error = mask_failure_text(&error);
                let failed =
                    self.record_codemode_failure(task_id, revision, checked_at, Some(next_check_at), &error, logs);
                let Some((paused, task)) = failed.await? else { return Ok(WatchCheckOutcome::Skipped) };
                if !self.is_live(epoch) {
                    return Ok(WatchCheckOutcome::Skipped);
                }
                if paused {
                    self.deps.notify_paused(&task, &error, true).await;
                }
                self.deps.changed(task_id);
                return Ok(if paused { WatchCheckOutcome::Paused } else { WatchCheckOutcome::Error });
            }
            ScheduledCodemodeOutcome::Ok { state, has_state, done, logs, .. } => {
                (has_state.then_some(state), done, logs)
            }
        };
        let settled = SettledCheck {
            checked: watch_definition(&routine.task),
            revision,
            epoch,
            checked_at,
            next_check_at: Some(next_check_at),
            woke: payload.is_some(),
            done,
            commit: CodemodeStateCommit {
                state,
                increment_runs: true,
                last_logs: Some(logs),
                event_cursor: None,
                expected_revision: Some(revision),
            },
        };
        if let Some(payload) = payload {
            // Deliver first; the state and `done` are committed only once the run was delivered.
            let current = self.store.list(task_id).await;
            if !self.is_live(epoch) || !current.is_some_and(|now| now.enabled && now.revision == revision) {
                return Ok(WatchCheckOutcome::Skipped);
            }
            let attempt = self.codemode.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            let event_id =
                format!("codemode-{}-{}-{attempt}", base36(checked_at), routine.codemode_runs.unwrap_or(0) + 1);
            let delivery = self.deliver_wake(task_id, &event_id, payload, signal, revision).await?;
            if !self.is_live(epoch) || *signal.borrow() {
                return Ok(WatchCheckOutcome::Skipped);
            }
            if delivery.ineligible {
                return Ok(WatchCheckOutcome::Skipped);
            }
            if !delivery.delivered {
                self.store
                    .mutate(task_id, |fresh| {
                        if !fresh.enabled || fresh.revision != revision {
                            return Mutation::quiet(());
                        }
                        let watch = fresh.watch.get_or_insert_with(WatchState::default);
                        watch.last_check_at = Some(checked_at);
                        watch.next_check_at = Some(next_check_at);
                        Mutation::persist(())
                    })
                    .await?;
                self.deps.changed(task_id);
                return Ok(WatchCheckOutcome::Error);
            }
            *over = self.settle_codemode(task_id, settled).await?;
            return Ok(WatchCheckOutcome::Changed);
        }
        *over = self.settle_codemode(task_id, settled).await?;
        Ok(WatchCheckOutcome::NoChange)
    }

    /// A check that went well: the row's health, then the state, the run count and the logs, then
    /// `done`. Answers whether the task is over.
    ///
    /// `done` counts only for the task that was checked. The revision knows its trigger, prompt and
    /// switch; `updatedAt` guards the rest, read here because the check's own run changed it. main
    /// passes no `updatedAt`, so there it can turn off a task that was just edited
    /// (`main/services/scheduled-task-triggers-main.ts:130`).
    pub(crate) async fn settle_codemode(&self, task_id: &str, check: SettledCheck) -> Result<bool, String> {
        let SettledCheck { checked, revision, epoch, checked_at, next_check_at, woke, done, commit } = check;
        let settled = self
            .store
            .mutate(task_id, |fresh| {
                if !self.is_live(epoch) || !fresh.enabled || fresh.revision != revision {
                    return Mutation::quiet(None);
                }
                let unedited = watch_definition(&fresh.task) == checked;
                let updated_at = unedited.then_some(fresh.task.updated_at);
                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                watch.last_error = None;
                watch.unsettled_failure = false;
                watch.failures = 0;
                watch.last_result = Some(if woke { "changed" } else { "no_change" }.to_owned());
                watch.last_check_at = Some(checked_at);
                if next_check_at.is_some() {
                    watch.next_check_at = next_check_at;
                }
                if woke {
                    watch.same_since = Some(checked_at);
                }
                Mutation::persist(Some(updated_at))
            })
            .await?;
        let Some(Some(updated_at)) = settled else { return Ok(false) };
        if !self.is_live(epoch) {
            return Ok(false);
        }
        let committed = self.store.commit_codemode_state(task_id, commit).await?;
        let over = match updated_at {
            Some(updated_at) if committed && done => self.complete(task_id, TaskCompletion::Done, updated_at).await,
            _ => false,
        };
        self.deps.changed(task_id);
        Ok(over)
    }

    /// `recordCodemodeFailure`: the third failure in a row pauses the task; answers whether it did.
    pub(crate) async fn record_codemode_failure(
        &self,
        task_id: &str,
        revision: u64,
        checked_at: u64,
        next_check_at: Option<u64>,
        error: &str,
        logs: Vec<String>,
    ) -> Result<Option<(bool, ScheduledTask)>, String> {
        let decision = self
            .store
            .mutate(task_id, |fresh| {
                if !fresh.enabled || fresh.revision != revision {
                    return Mutation::quiet(None);
                }
                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                watch.failures += 1;
                watch.last_error = Some(utf16_prefix(error, 200).to_owned());
                watch.last_result = Some("error".to_owned());
                watch.last_check_at = Some(checked_at);
                if next_check_at.is_some() {
                    watch.next_check_at = next_check_at;
                }
                let pause = watch.failures >= WATCH_FAILURES_BEFORE_PAUSE;
                if pause {
                    fresh.enabled = false;
                }
                Mutation::persist(Some((pause, fresh.task.clone())))
            })
            .await?
            .flatten();
        if decision.is_some() {
            let logged = CodemodeStateCommit { last_logs: Some(logs), ..CodemodeStateCommit::default() };
            if let Err(error) = self.store.commit_codemode_state(task_id, logged).await {
                self.deps.on_error(&error);
            }
        }
        Ok(decision)
    }

    /// `deliverTransactionalWake`: take the task's gap, day count and event id, run the task, and
    /// give them back when nothing was delivered.
    pub(crate) async fn deliver_wake(
        &self,
        task_id: &str,
        event_id: &str,
        payload: String,
        signal: &watch::Receiver<bool>,
        revision: u64,
    ) -> Result<WakeDelivery, String> {
        let now = self.deps.now_ms();
        let today = day_key(now, &self.deps.time_zone());
        let admitted = self
            .store
            .mutate(task_id, |fresh| {
                let count = fresh.day.as_ref().map_or(0, |day| day.count_for(&today));
                if !fresh.enabled
                    || fresh.revision != revision
                    || fresh.seen_event_ids.iter().any(|seen| seen == event_id)
                    || fresh.last_run_at.is_some_and(|last| now.saturating_sub(last) < TRIGGER_MIN_GAP_MS as u64)
                    || count >= TRIGGER_PER_DAY_LIMIT
                {
                    return Mutation::quiet(None);
                }
                let before = GateBefore { last_run_at: fresh.last_run_at, day: fresh.day.clone() };
                fresh.last_run_at = Some(now);
                fresh.day = Some(DayCount { key: today.clone(), count: count + 1 });
                fresh.seen_event_ids.push(event_id.to_owned());
                let excess = fresh.seen_event_ids.len().saturating_sub(WAKE_SEEN_EVENT_IDS);
                fresh.seen_event_ids.drain(..excess);
                Mutation::persist(Some(before))
            })
            .await?
            .flatten();
        let Some(before) = admitted else { return Ok(WakeDelivery::default()) };
        let Ok(_permit) = Arc::clone(&self.concurrency).acquire_owned().await else {
            return Ok(WakeDelivery::default());
        };
        if self.is_stopped() || *signal.borrow() || !self.deps.is_active() {
            self.refund_wake(task_id, event_id, revision, &today, before).await;
            return Ok(WakeDelivery::default());
        }
        let run_id = format!("event:{task_id}:{event_id}");
        let event = TriggerEvent { event_id: event_id.to_owned(), source: "watch".to_owned(), payload };
        let run = self.deps.run_event(task_id, event, &run_id).await;
        let interrupted = self.is_stopped() || *signal.borrow();
        match run {
            Ok(_) if interrupted => Ok(WakeDelivery::default()),
            Ok(run) => {
                let delivered = wake_delivered(Some(&run));
                if !delivered {
                    self.refund_wake(task_id, event_id, revision, &today, before).await;
                }
                Ok(WakeDelivery { delivered, ineligible: false })
            }
            Err(error) => {
                self.refund_wake(task_id, event_id, revision, &today, before).await;
                if interrupted {
                    return Ok(WakeDelivery::default());
                }
                let ineligible = self.deps.is_ineligible_error(&error);
                if !ineligible {
                    self.deps.on_error(&error);
                }
                Ok(WakeDelivery { delivered: false, ineligible })
            }
        }
    }

    async fn refund_wake(&self, task_id: &str, event_id: &str, revision: u64, today: &str, before: GateBefore) {
        let refunded = self
            .store
            .mutate(task_id, |fresh| {
                if fresh.revision != revision {
                    return Mutation::quiet(());
                }
                let count = fresh.day.as_ref().map_or(0, |day| day.count_for(today));
                fresh.day =
                    if count > 0 { Some(DayCount { key: today.to_owned(), count: count - 1 }) } else { before.day };
                fresh.last_run_at = before.last_run_at;
                fresh.seen_event_ids.retain(|seen| seen != event_id);
                Mutation::persist(())
            })
            .await;
        if let Err(error) = refunded {
            self.deps.on_error(&error);
        }
    }
}

/// Leaves the in-flight set when its check ends, however it ends.
struct InFlight {
    watches: Arc<CodemodeWatches>,
    task_id: String,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        guard(&self.watches.in_flight).remove(&self.task_id);
    }
}
