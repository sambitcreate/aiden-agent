//! TS `schedule-execution.ts` `createScheduleExecution`: every scheduled run, whatever started
//! it, goes through here — one run per task at a time, the run record, the analytics count, the
//! notification and the `schedule:updated` broadcast.
//!
//! The chat/script work itself is a port ([`ScheduleRunDelivery`]); the record, the count, the
//! notification and the broadcast are a port too ([`ScheduleExecutionSink`]), so the desktop wires
//! them to the store, product analytics, the system notification and the window's event loop.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_core::utf16_prefix;
use async_trait::async_trait;
use tokio::sync::watch;

use crate::chat_delivery::{RunChat, ScheduledRunTrigger, TaskRunDeliveryOptions, TaskRunOutcome, TaskRunSkipReason};
use crate::precheck::{
    PrecheckCommit, PrecheckGate, PrecheckRunnerPort, PrecheckStateStore, TurnAdmitted, gate_precheck, has_precheck,
};
use crate::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};

/// TS `execution.run(task, runId, trigger)`: what started this run and what a watch saw change.
#[derive(Debug, Clone, Default)]
pub struct ScheduledExecutionOptions {
    pub run_id: Option<String>,
    pub trigger: Option<ScheduledRunTrigger>,
    /// A trigger's event reaches the model only as fenced data after the prompt.
    pub event_text: Option<String>,
}

/// TS `deliverTaskRunToChat`: the chat or script work a run does.
#[async_trait]
pub trait ScheduleRunDelivery: Send + Sync {
    async fn deliver(&self, task: ScheduledTask, options: TaskRunDeliveryOptions) -> Result<TaskRunOutcome, String>;
}

/// Everything a finished run owes besides its chat work (TS `store.recordRun`,
/// `reportScheduledTaskRan`, `notify`, `ipcMain.broadcast("schedule:updated")`, `logger.warn`).
#[async_trait]
pub trait ScheduleExecutionSink: Send + Sync {
    async fn record_run(&self, run: ScheduledRun) -> Result<ScheduledRun, String>;
    /// The run's record couldn't be written: the task itself still says when and how it ended
    /// (`store.updateRuntime(task.id, { lastRunAt, lastResult, lastError })`).
    async fn record_outcome_only(&self, _run: &ScheduledRun) {}
    /// `ipcMain.broadcast("schedule:updated", { taskId, run })`.
    fn broadcast_run(&self, task_id: &str, run: &ScheduledRun);
    /// TS `notify(task, error ?? output, chatId)` (`showScheduledNotification`).
    fn notify(&self, task: &ScheduledTask, body: &str, chat_id: Option<&str>);
    /// TS `logger.warn("schedule", ...)`.
    fn warn(&self, message: &str);
    /// `settleRoutineFire`: drop a settled Bot routine fire receipt (no-op for chat tasks).
    async fn settle_routine_fire(&self, _task_id: &str, _request_id: &str) {}
    /// TS `reportScheduledTaskRan`: one `scheduled_task_ran` per counted run.
    fn report_scheduled_task_ran(&self, trigger: &str, result: &str);
    fn now_ms(&self) -> i64;
}

/// TS `analyticsRunTrigger`: the trigger kind a run is counted under (no trigger = by hand).
/// A trigger task's run is counted under its source; scheduled tasks only watch here.
fn analytics_trigger(trigger: Option<&ScheduledRunTrigger>) -> &'static str {
    match trigger {
        Some(ScheduledRunTrigger::Automatic { .. }) => "automatic",
        Some(ScheduledRunTrigger::Trigger { .. }) => "watch",
        Some(ScheduledRunTrigger::Manual { .. }) | None => "manual",
    }
}

/// TS `reportScheduledTaskRan`: a cancelled or skipped run is neither a success nor a failure, so
/// it is not counted; a run that ended blocked by a permission did fail.
fn counted_result(result: ScheduledRunResult) -> &'static str {
    match result {
        ScheduledRunResult::Success => "success",
        ScheduledRunResult::Silent => "silent",
        _ => "failed",
    }
}

type PrecheckHook = (Arc<dyn PrecheckRunnerPort>, PrecheckStateStore);

/// How a run ended, before it is recorded.
struct Ended {
    result: ScheduledRunResult,
    output: String,
    error: Option<String>,
    chat_id: Option<String>,
    skip_reason: Option<String>,
    /// Stopped with the chat's own Stop button.
    stopped: bool,
}

impl Ended {
    fn new(result: ScheduledRunResult) -> Self {
        Self { result, output: String::new(), error: None, chat_id: None, skip_reason: None, stopped: false }
    }

    fn failed(error: &str) -> Self {
        Self { error: Some(utf16_prefix(error, 4_096).to_owned()), ..Self::new(ScheduledRunResult::Error) }
    }
}

/// TS `createScheduleExecution`.
pub struct ScheduledTaskExecution {
    cancels: std::sync::Mutex<HashMap<String, watch::Sender<bool>>>,
    delivery: Arc<dyn ScheduleRunDelivery>,
    sink: Arc<dyn ScheduleExecutionSink>,
    run_id_source: Arc<dyn Fn() -> String + Send + Sync>,
    /// The Bot session and delivery ports Bot routine runs use (`createBotRoutineExecutor`).
    bot_host: std::sync::Mutex<Option<Arc<dyn crate::bot_routine::BotRoutineHost>>>,
    /// What runs a cron task's pre-check, and where its state is kept.
    precheck_runner: std::sync::Mutex<Option<PrecheckHook>>,
}

impl ScheduledTaskExecution {
    pub fn new(
        delivery: Arc<dyn ScheduleRunDelivery>,
        sink: Arc<dyn ScheduleExecutionSink>,
        run_id_source: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            cancels: std::sync::Mutex::new(HashMap::new()),
            delivery,
            sink,
            run_id_source,
            bot_host: std::sync::Mutex::new(None),
            precheck_runner: std::sync::Mutex::new(None),
        }
    }

    /// Installs what runs a cron task's pre-check; without it such a task's run is skipped.
    pub fn set_precheck_runner(&self, runner: Arc<dyn PrecheckRunnerPort>, state_store: PrecheckStateStore) {
        *Self::lock(&self.precheck_runner) = Some((runner, state_store));
    }

    /// Installs the Bot session and delivery ports Bot routine runs use (the Bot surfaces wire
    /// this once the Bot runtime is open).
    pub fn set_bot_routine_host(&self, host: Arc<dyn crate::bot_routine::BotRoutineHost>) {
        *Self::lock(&self.bot_host) = Some(host);
    }

    /// Whether a Bot host is installed, so Bot routines can run.
    pub fn has_bot_routine_host(&self) -> bool {
        Self::lock(&self.bot_host).is_some()
    }

    fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// TS `activeControllers.has(taskId)`.
    pub fn is_running(&self, task_id: &str) -> bool {
        Self::lock(&self.cancels).contains_key(task_id)
    }

    /// TS `cancel(taskId)`: `true` when a run was there to stop.
    pub fn cancel(&self, task_id: &str) -> bool {
        let Some(cancel) = Self::lock(&self.cancels).get(task_id).cloned() else {
            return false;
        };
        // A closed channel means the run already finished; `abort()` is a no-op then too.
        cancel.send(true).ok();
        true
    }

    /// TS `cancelAll()`: the tasks whose runs it stopped.
    pub fn cancel_all(&self) -> Vec<String> {
        let runs: Vec<(String, watch::Sender<bool>)> =
            Self::lock(&self.cancels).iter().map(|(id, cancel)| (id.clone(), cancel.clone())).collect();
        for (_, cancel) in &runs {
            cancel.send(true).ok();
        }
        runs.into_iter().map(|(id, _)| id).collect()
    }

    /// TS `run(task, runId, trigger)`: one run per task at a time, recorded, counted, notified
    /// and broadcast whatever the notification or the delivery did.
    pub async fn run(&self, task: ScheduledTask, options: ScheduledExecutionOptions) -> Result<ScheduledRun, String> {
        if self.is_running(&task.id) {
            return Err("This scheduled task is already running.".to_owned());
        }
        let (cancel_tx, cancel_rx) = watch::channel(false);
        Self::lock(&self.cancels).insert(task.id.clone(), cancel_tx);
        if task.bot_id.is_some() {
            let host = Self::lock(&self.bot_host).clone();
            let outcome = match host {
                Some(host) => {
                    crate::bot_routine::run_bot_routine(
                        host,
                        self.sink.as_ref(),
                        task.clone(),
                        crate::bot_routine::BotRoutineRunOptions {
                            run_id: options.run_id.clone(),
                            fallback_run_id: (self.run_id_source)(),
                            trigger: options.trigger.clone(),
                            cancel: Some(cancel_rx),
                        },
                    )
                    .await
                }
                None => Err("Bot routines are not available here.".to_owned()),
            };
            Self::lock(&self.cancels).remove(&task.id);
            return outcome;
        }
        let started_at = self.sink.now_ms();
        let trigger = options.trigger.clone();
        let ended = self.settle(&task, &options, &cancel_rx).await;
        // Stopped from the task list (the scheduler's cancel) or with the chat's Stop button.
        let cancelled = *cancel_rx.borrow() || ended.stopped;
        let result = match ended.result {
            ScheduledRunResult::Error if *cancel_rx.borrow() => ScheduledRunResult::Blocked,
            result => result,
        };
        let run = ScheduledRun {
            id: options.run_id.clone().unwrap_or_else(|| (self.run_id_source)()),
            task_id: task.id.clone(),
            started_at,
            finished_at: self.sink.now_ms(),
            result,
            output: ended.output,
            error: ended.error,
            chat_id: ended.chat_id,
            cancelled: (result == ScheduledRunResult::Blocked && cancelled).then_some(true),
            skip_reason: ended.skip_reason,
            // TS `...(trigger?.kind === "manual" ? { byHand: true } : {})`.
            by_hand: matches!(trigger, Some(ScheduledRunTrigger::Manual { .. })).then_some(true),
        };
        let run = match self.sink.record_run(run.clone()).await {
            Ok(recorded) => recorded,
            Err(failure) => {
                self.sink.warn(&format!("Failed to record scheduled run {} for task {}: {failure}", run.id, task.id));
                self.sink.record_outcome_only(&run).await;
                run
            }
        };
        // A cancelled or skipped run is neither a success nor a failure, so it is not counted.
        if !cancelled && run.result != ScheduledRunResult::Skipped {
            self.sink.report_scheduled_task_ran(analytics_trigger(trigger.as_ref()), counted_result(run.result));
        }
        if !matches!(run.result, ScheduledRunResult::Silent | ScheduledRunResult::Skipped) && !cancelled {
            let body = run.error.clone().unwrap_or_else(|| run.output.clone());
            self.sink.notify(&task, &body, run.chat_id.as_deref());
        }
        self.sink.broadcast_run(&task.id, &run);
        Self::lock(&self.cancels).remove(&task.id);
        Ok(run)
    }

    /// The run's own work: the pre-check, then the chat or script.
    async fn settle(
        &self,
        task: &ScheduledTask,
        options: &ScheduledExecutionOptions,
        cancel: &watch::Receiver<bool>,
    ) -> Ended {
        let mut task = task.clone();
        let mut admitted = TurnAdmitted::default();
        if has_precheck(&task) {
            match self.precheck(&task, cancel).await {
                Ok((prompt, hook)) => {
                    task.prompt = Some(prompt);
                    admitted = hook;
                }
                Err(ended) => return ended,
            }
        }
        let options = TaskRunDeliveryOptions {
            trigger: options.trigger.clone(),
            event_text: options.event_text.clone(),
            cancel: Some(cancel.clone()),
            admitted,
            chat: RunChat::default(),
        };
        let chat = options.chat.clone();
        let delivery = Arc::clone(&self.delivery);
        let mut work = Box::pin(async move { delivery.deliver(task, options).await });
        // A cancelled run settles at once: the scheduler may be waiting for it (pause, delete,
        // edit, the kill switch), so it must not wait on the chat to stop its turn. The delivery
        // goes on by itself, so the chat still says the run was cancelled.
        let mut stop = cancel.clone();
        let delivered = tokio::select! {
            outcome = &mut work => outcome,
            Ok(_) = stop.wait_for(|cancelled| *cancelled) => {
                drop(tokio::spawn(work));
                return Ended { chat_id: chat.get(), ..Ended::failed(CANCELLED) };
            }
        };
        match delivered {
            Ok(TaskRunOutcome::Ran { chat_id, execution } | TaskRunOutcome::FellBack { chat_id, execution }) => Ended {
                result: execution.result,
                output: execution.output,
                error: execution.error,
                chat_id: Some(chat_id),
                skip_reason: None,
                stopped: execution.cancelled,
            },
            Ok(TaskRunOutcome::Skipped { reason, chat_id, output }) => {
                let reason = match reason {
                    TaskRunSkipReason::ChatBusy => "chat_busy",
                    TaskRunSkipReason::ChatBudget => "chat_budget",
                };
                Ended {
                    output,
                    chat_id: Some(chat_id),
                    skip_reason: Some(reason.to_owned()),
                    ..Ended::new(ScheduledRunResult::Skipped)
                }
            }
            Err(cause) => Ended::failed(&cause),
        }
    }

    /// `Ok`: the model runs with this prompt. `Err`: the check already settled the run.
    async fn precheck(
        &self,
        task: &ScheduledTask,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(String, TurnAdmitted), Ended> {
        let Some((runner, store)) = Self::lock(&self.precheck_runner).clone() else {
            let error = "Pre-checks aren't available here.".to_owned();
            return Err(Ended { output: error.clone(), error: Some(error), ..Ended::new(ScheduledRunResult::Skipped) });
        };
        let saved = store.load(&task.id);
        let mut stop = cancel.clone();
        let outcome = tokio::select! {
            outcome = runner.run_precheck(task, &saved) => outcome,
            Ok(_) = stop.wait_for(|cancelled| *cancelled) => return Err(Ended::failed(CANCELLED)),
        };
        match gate_precheck(task, &saved, outcome) {
            PrecheckGate::Failed { error, unavailable: true } => {
                Err(Ended { output: error.clone(), error: Some(error), ..Ended::new(ScheduledRunResult::Skipped) })
            }
            PrecheckGate::Failed { error, unavailable: false } => Err(Ended::failed(&error)),
            PrecheckGate::Quiet { record, done } => {
                let commit = PrecheckCommit { runner, store, task_id: task.id.clone(), record, done };
                Err(match commit.commit().await {
                    Ok(()) => Ended {
                        skip_reason: Some("precheck_silent".to_owned()),
                        ..Ended::new(ScheduledRunResult::Silent)
                    },
                    Err(error) => Ended::failed(&error),
                })
            }
            PrecheckGate::Wake { prompt, record, done } => {
                let commit = PrecheckCommit { runner, store, task_id: task.id.clone(), record, done };
                Ok((prompt, TurnAdmitted::with(commit)))
            }
        }
    }
}

const CANCELLED: &str = "Scheduled task was cancelled.";

/// The one `scheduled_task_ran` a finished run owes, for sinks that report through
/// `aiden_analytics` (`scheduled_task_ran` in `events.rs`).
pub fn scheduled_task_ran_props(trigger: &str, result: &str) -> aiden_json::Object {
    let mut props = aiden_json::Object::new();
    props.insert("trigger", aiden_json::Value::from(trigger));
    props.insert("result", aiden_json::Value::from(result));
    props
}
