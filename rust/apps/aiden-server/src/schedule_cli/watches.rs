//! JavaScript watches in `aiden serve`: each task's check runs on its own timer and starts the task
//! when it asks to (`syncCodemodeWatches` and `tickWatch` in `packages/cli/src/schedules.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_schedule::codemode::ScheduledCodemodeOutcome;
use aiden_schedule::codemode_triggers::{codemode_watch_interval_ms, wake_delivered};
use aiden_schedule::service::{ScheduleServiceCore, ScheduledRunTrigger, ServiceMutationOptions};
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};
use base64::Engine as _;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::checks::CliChecks;
use super::is_codemode_watch_trigger;

/// Checks that may fail in a row before the task is paused.
const FAILURES_TO_PAUSE: u32 = 3;

struct Watch {
    interval_ms: u64,
    definition: Value,
    cancel: CancellationToken,
    timer: tokio::task::JoinHandle<()>,
}

/// The profile's running watches.
pub(crate) struct CliWatches {
    service: Weak<ScheduleServiceCore>,
    store: Arc<ScheduleStore>,
    checks: Arc<CliChecks>,
    warn: Arc<dyn Fn(&str) + Send + Sync>,
    watches: Mutex<HashMap<String, Watch>>,
}

fn now_ms() -> i64 {
    SystemClock::new().now_ms()
}

fn random_id(prefix: &str) -> String {
    let random = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes());
    format!("{prefix}_{random}")
}

/// How often a task this server watches is checked; `None` for every other task, a Bot's included.
fn watch_interval_ms(task: &ScheduledTask) -> Option<u64> {
    let trigger = task.trigger.as_ref().filter(|trigger| is_codemode_watch_trigger(trigger))?;
    if !task.enabled || task.bot_id.is_some() {
        return None;
    }
    codemode_watch_interval_ms(trigger)
}

/// What a watch checks and may do about it. Runs change the rest of a task's record, so its
/// revision can't say whether a person edited it.
fn definition(task: &ScheduledTask) -> Value {
    json!([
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

/// What one check means for its watch.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    Again,
    Stop,
}

impl CliWatches {
    pub(crate) fn new(
        service: &Arc<ScheduleServiceCore>,
        store: Arc<ScheduleStore>,
        checks: Arc<CliChecks>,
        warn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self { service: Arc::downgrade(service), store, checks, warn, watches: Mutex::default() })
    }

    /// Watches what is on and stops watching what isn't. A new watch is first checked after one
    /// interval, and a changed one starts its interval again.
    pub(crate) async fn sync(self: &Arc<Self>) {
        let Some(service) = self.service.upgrade() else { return };
        let mut due = HashMap::new();
        if service.is_active().await && service.is_globally_enabled().await {
            for task in self.store.list().await {
                if let Some(interval) = watch_interval_ms(&task) {
                    due.insert(task.id.clone(), (interval, definition(&task)));
                }
            }
        }
        let mut watches = self.watches.lock().await;
        watches.retain(|id, watch| {
            let kept = !watch.timer.is_finished()
                && due.get(id).is_some_and(|(interval, definition)| {
                    *interval == watch.interval_ms && *definition == watch.definition
                });
            if !kept {
                watch.cancel.cancel();
            }
            kept
        });
        for (id, (interval_ms, definition)) in due {
            if watches.contains_key(&id) {
                continue;
            }
            let cancel = CancellationToken::new();
            let timer = tokio::spawn(Arc::clone(self).watch(id.clone(), interval_ms, cancel.clone()));
            watches.insert(id, Watch { interval_ms, definition, cancel, timer });
        }
    }

    /// No check starts after this; one that is running is dropped.
    pub(crate) async fn stop(&self) {
        for (_, watch) in self.watches.lock().await.drain() {
            watch.cancel.cancel();
        }
    }

    #[cfg(test)]
    pub(super) async fn running(&self) -> Vec<String> {
        self.watches.lock().await.keys().cloned().collect()
    }

    #[cfg(test)]
    pub(super) async fn timer(&self, task_id: &str) -> Option<tokio::task::Id> {
        self.watches.lock().await.get(task_id).map(|watch| watch.timer.id())
    }

    async fn watch(self: Arc<Self>, task_id: String, interval_ms: u64, cancel: CancellationToken) {
        let mut failures = 0;
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(Duration::from_millis(interval_ms)) => {}
            }
            match self.tick(&task_id, &mut failures, &cancel).await {
                Ok(Next::Again) => {}
                Ok(Next::Stop) => return,
                Err(error) => (self.warn)(&format!("aiden: codemode watch {task_id} failed: {error}")),
            }
        }
    }

    /// The task as it is now, unless it was edited, turned off or removed since `checked` was read:
    /// what an old check found says nothing about what the task is now, so it is dropped.
    async fn unedited(&self, checked: &ScheduledTask) -> Option<ScheduledTask> {
        let task = self.store.get(&checked.id).await?;
        (watch_interval_ms(&task).is_some() && definition(&task) == definition(checked)).then_some(task)
    }

    async fn record_failure(&self, task_id: &str, started_at: i64, error: String) {
        let run = ScheduledRun {
            id: random_id("run"),
            task_id: task_id.to_owned(),
            started_at,
            finished_at: now_ms(),
            result: ScheduledRunResult::Error,
            output: String::new(),
            error: Some(error),
            chat_id: None,
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        };
        if let Err(error) = self.store.record_run(run).await {
            (self.warn)(&format!("aiden: failed to record watch error for task {task_id}: {error}"));
        }
    }

    pub(super) async fn tick(
        &self,
        task_id: &str,
        failures: &mut u32,
        cancel: &CancellationToken,
    ) -> Result<Next, String> {
        let Some(service) = self.service.upgrade() else { return Ok(Next::Stop) };
        let Some(task) = self.store.get(task_id).await.filter(|task| watch_interval_ms(task).is_some()) else {
            return Ok(Next::Stop);
        };
        let now = now_ms();
        if task.expires_at.is_some_and(|expires_at| now >= expires_at) {
            // The service records the skipped run and turns the task off.
            service.process_due(false).await?;
            return Ok(Next::Stop);
        }
        let outcome = tokio::select! {
            () = cancel.cancelled() => return Ok(Next::Stop),
            outcome = self.checks.run(&task, now) => outcome?,
        };
        if cancel.is_cancelled() {
            return Ok(Next::Stop);
        }
        if self.unedited(&task).await.is_none() {
            return Ok(Next::Again);
        }
        let (prompt, done) = match &outcome {
            ScheduledCodemodeOutcome::Err { error, unavailable: true, .. } => {
                (self.warn)(&format!("aiden: codemode watch {task_id} skipped: {error}"));
                return Ok(Next::Again);
            }
            ScheduledCodemodeOutcome::Err { error, .. } => {
                *failures += 1;
                self.record_failure(task_id, now, error.clone()).await;
                if *failures < FAILURES_TO_PAUSE {
                    return Ok(Next::Again);
                }
                let Some(current) = self.unedited(&task).await else { return Ok(Next::Again) };
                let expected_updated_at = Some(current.updated_at);
                service.pause(task_id, ServiceMutationOptions { expected_updated_at, ..Default::default() }).await?;
                return Ok(Next::Stop);
            }
            ScheduledCodemodeOutcome::Ok { woke, wake_prompt, done, .. } => {
                *failures = 0;
                (wake_prompt.clone().filter(|_| *woke), *done)
            }
        };
        if let Some(payload) = prompt {
            let Some(reservation) = self.checks.state.reserve_wake(task_id, now)? else { return Ok(Next::Again) };
            let event =
                ScheduledRunTrigger::Event { event_id: random_id("watch"), source: "watch".to_owned(), payload };
            let run = service.run_event(task_id, event, &random_id("run")).await;
            if !run.as_ref().is_ok_and(|run| wake_delivered(Some(run))) {
                self.checks.state.refund_wake(task_id, reservation)?;
                run.map_err(|error| error.message().to_owned())?;
                return Ok(Next::Again);
            }
        }
        let Some(current) = self.unedited(&task).await else { return Ok(Next::Again) };
        self.checks.commit(task_id, &outcome, now_ms())?;
        if done {
            service.complete_task(task_id, Some("done"), Some(current.updated_at)).await?;
            return Ok(Next::Stop);
        }
        Ok(Next::Again)
    }
}
