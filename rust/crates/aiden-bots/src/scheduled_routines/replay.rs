//! Fires a routine claimed and has not settled: what is replayed, and when
//! (`queuePendingRecovery` in `schedule-service-core.ts`).

use std::collections::HashMap;
use std::sync::Arc;

use aiden_schedule::service::ScheduledRunTrigger as RealTrigger;
use aiden_schedule::types::{PendingRoutineFire as RealFire, ScheduledTask as RealTask};

use super::{
    BotRoutineTiming, ScheduleServiceCore, ScheduledRun, ScheduledRunTrigger, ScheduledTask, from_real_task,
    from_real_timing, run_schedule_future,
};

/// `PENDING_RETRY_INTERVAL_MS`
const RETRY_INTERVAL_MS: i64 = 60_000;
/// How often the wait doubles.
const RETRY_DOUBLINGS: u32 = 3;

pub(super) fn from_real_trigger(trigger: RealTrigger, timezone: &str) -> ScheduledRunTrigger {
    match trigger {
        RealTrigger::Automatic { fire_time } => ScheduledRunTrigger::Automatic {
            fire_time,
            routine_timing: Some(BotRoutineTiming {
                scheduled_for: Some(fire_time),
                timezone: Some(timezone.to_owned()),
            }),
        },
        RealTrigger::Manual { key } => ScheduledRunTrigger::Manual { key },
        RealTrigger::Event { event_id, source, payload } => ScheduledRunTrigger::Event { event_id, source, payload },
    }
}

/// The task and trigger a claimed fire runs with: what the routine said when it fired. A retry that a
/// later run, a due fire or an edit overtook only looks for the answer it may already have.
pub(super) fn replayed_fire(task: &RealTask, fire: &RealFire, now: i64) -> (ScheduledTask, ScheduledRunTrigger) {
    let mut replayed = from_real_task(task.clone());
    let overtaken = task.prompt.as_deref() != Some(fire.prompt.as_str())
        || task.next_run_at.is_some_and(|next| next <= now)
        || task.last_run_at.unwrap_or(0) > fire.fire_time;
    replayed.prompt = Some(fire.prompt.clone());
    replayed.name.clone_from(&fire.name);
    let timing = fire.routine_timing.clone().map(from_real_timing);
    if let Some(timezone) = timing.as_ref().and_then(|timing| timing.timezone.clone()) {
        replayed.timezone = timezone;
    }
    let trigger = match &fire.retry {
        Some(retry) => ScheduledRunTrigger::Retry {
            request_id: fire.request_id.clone(),
            failed_run_id: retry.failed_run_id.clone(),
            attempt: retry.attempt,
            verified_tool_free: retry.verified_tool_free == Some(true),
            observe_only: fire.observe_only == Some(true) || overtaken,
            routine_timing: timing,
        },
        None => ScheduledRunTrigger::Automatic {
            fire_time: fire.fire_time,
            routine_timing: timing.or_else(|| {
                Some(BotRoutineTiming {
                    scheduled_for: Some(fire.fire_time),
                    timezone: Some(replayed.timezone.clone()),
                })
            }),
        },
    };
    (replayed, trigger)
}

/// When a routine with a claimed fire is looked at again: one minute after a look that settled
/// nothing, then twice as long each time, up to 8 minutes. A queued retry waits for its own time.
#[derive(Default)]
pub struct PendingFireReplays {
    waits: HashMap<String, Wait>,
}

#[derive(Clone, Copy)]
struct Wait {
    until: i64,
    failures: u32,
}

impl PendingFireReplays {
    /// The fire of `task` to replay now.
    pub fn due(&self, task: &RealTask, now: i64) -> Option<RealFire> {
        if self.waits.get(&task.id).is_some_and(|wait| now < wait.until) {
            return None;
        }
        task.pending_routine_fires.iter().flatten().find(|fire| fire.fire_time <= now).cloned()
    }

    /// The task runs now. If that run leaves its fire claimed, the first look at it waits a minute.
    pub fn running(&mut self, task_id: &str, now: i64) {
        self.waits
            .entry(task_id.to_owned())
            .or_insert(Wait { until: now.saturating_add(RETRY_INTERVAL_MS), failures: 1 });
    }

    /// `fire` was replayed, and `task` is what is stored now.
    pub fn replayed(&mut self, task_id: &str, fire: &RealFire, task: Option<&RealTask>, now: i64) {
        let left = task.and_then(|task| task.pending_routine_fires.as_deref()).unwrap_or_default();
        let still_owed = left.iter().any(|pending| pending.request_id == fire.request_id);
        let later = left.iter().map(|pending| pending.fire_time).min().filter(|first| *first > now);
        if let Some(until) = later {
            self.waits.insert(task_id.to_owned(), Wait { until, failures: 0 });
        } else if still_owed {
            let failures = (self.waits.get(task_id).map_or(0, |wait| wait.failures) + 1).min(RETRY_DOUBLINGS + 1);
            let backoff = RETRY_INTERVAL_MS << (failures - 1);
            self.waits.insert(task_id.to_owned(), Wait { until: now.saturating_add(backoff), failures });
        } else {
            self.waits.remove(task_id);
        }
    }

    /// Forgets the routines that have nothing left to replay.
    pub fn keep(&mut self, tasks: &[RealTask]) {
        self.waits.retain(|id, _| {
            tasks
                .iter()
                .any(|task| &task.id == id && task.pending_routine_fires.as_ref().is_some_and(|f| !f.is_empty()))
        });
    }
}

impl ScheduleServiceCore {
    /// Replays every claimed fire whose time has come.
    pub fn retry_pending(&self) -> Vec<ScheduledRun> {
        self.replay_claimed(&mut PendingFireReplays::default(), false)
    }

    /// Replays the claimed fires `replays` says to look at now. A running routine is left to its run.
    pub fn replay_due(&self, replays: &mut PendingFireReplays) -> Vec<ScheduledRun> {
        self.replay_claimed(replays, true)
    }

    fn replay_claimed(&self, replays: &mut PendingFireReplays, skip_running: bool) -> Vec<ScheduledRun> {
        let store = Arc::clone(self.deps.store.inner_store());
        let tasks = run_schedule_future(async { store.list().await });
        replays.keep(&tasks);
        let mut out = Vec::new();
        for mut task in tasks {
            if skip_running && self.is_running(&task.id) {
                replays.running(&task.id, self.now());
                continue;
            }
            while let Some(fire) = replays.due(&task, self.now()) {
                let now = self.now();
                let (replayed, trigger) = replayed_fire(&task, &fire, now);
                if let Ok(run) = self.run_direct(&replayed, Some(fire.request_id.clone()), Some(trigger)) {
                    out.push(run);
                }
                let stored = run_schedule_future(async { store.get(&task.id).await });
                replays.replayed(&task.id, &fire, stored.as_ref(), self.now());
                let Some(stored) = stored else { break };
                task = stored;
            }
        }
        out
    }
}
