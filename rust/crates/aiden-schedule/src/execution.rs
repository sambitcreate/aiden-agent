//! TS `schedule-execution.ts` `createScheduleExecution`: every scheduled run, whatever started
//! it, goes through here — one run per task at a time, the run record, the analytics count, the
//! notification and the `schedule:updated` broadcast.
//!
//! The chat/script work itself is a port ([`ScheduleRunDelivery`]); the record, the count, the
//! notification and the broadcast are a port too ([`ScheduleExecutionSink`]), so the desktop wires
//! them to the store, product analytics, the system notification and the window's event loop.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::watch;

use crate::chat_delivery::{ScheduledRunTrigger, TaskRunDeliveryOptions, TaskRunOutcome, TaskRunSkipReason};
use crate::precheck::{PrecheckGateOutcome, PrecheckRunnerPort, PrecheckStateStore, evaluate_cron_precheck};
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

type PrecheckHook = (Arc<dyn PrecheckRunnerPort>, Arc<PrecheckStateStore>);

struct PendingPrecheckCommit {
    runner: Arc<dyn PrecheckRunnerPort>,
    state_store: Arc<PrecheckStateStore>,
    next_record: crate::precheck::PrecheckStateRecord,
    done: bool,
}

/// TS `createScheduleExecution`.
pub struct ScheduledTaskExecution {
    cancels: std::sync::Mutex<HashMap<String, watch::Sender<bool>>>,
    delivery: Arc<dyn ScheduleRunDelivery>,
    sink: Arc<dyn ScheduleExecutionSink>,
    run_id_source: Arc<dyn Fn() -> String + Send + Sync>,
    /// The Bot session and delivery ports Bot routine runs use (`createBotRoutineExecutor`).
    bot_host: std::sync::Mutex<Option<Arc<dyn crate::bot_routine::BotRoutineHost>>>,
    /// Optional zero-token cron precheck runner + state store.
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

    /// Install the zero-token cron precheck runner and its state store.
    pub fn set_precheck_runner(&self, runner: Arc<dyn PrecheckRunnerPort>, state_store: Arc<PrecheckStateStore>) {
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

    /// TS `cancelAll()`.
    pub fn cancel_all(&self) {
        let senders: Vec<watch::Sender<bool>> = Self::lock(&self.cancels).values().cloned().collect();
        for cancel in senders {
            cancel.send(true).ok();
        }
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
        let run_id = options.run_id.clone().unwrap_or_else(|| (self.run_id_source)());
        let trigger = options.trigger.clone();
        let mut effective_event_text = options.event_text.clone();
        let mut pending_precheck_commit: Option<PendingPrecheckCommit> = None;
        if task.precheck.is_some() && task.trigger.is_none() {
            let Some((runner, state_store)) = Self::lock(&self.precheck_runner).clone() else {
                let run = ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at: self.sink.now_ms(),
                    result: ScheduledRunResult::Error,
                    output: String::new(),
                    error: Some("Pre-check runner is unavailable.".to_owned()),
                    chat_id: task.chat_id.clone(),
                    cancelled: None,
                    skip_reason: None,
                    by_hand: matches!(trigger, Some(ScheduledRunTrigger::Manual { .. })).then_some(true),
                };
                let run = match self.sink.record_run(run).await {
                    Ok(recorded) => recorded,
                    Err(failure) => {
                        Self::lock(&self.cancels).remove(&task.id);
                        return Err(failure);
                    }
                };
                self.sink.report_scheduled_task_ran(analytics_trigger(trigger.as_ref()), counted_result(run.result));
                if let Some(body) = run.error.as_deref() {
                    self.sink.notify(&task, body, run.chat_id.as_deref());
                }
                self.sink.broadcast_run(&task.id, &run);
                Self::lock(&self.cancels).remove(&task.id);
                return Ok(run);
            };
            match evaluate_cron_precheck(&task, runner.as_ref(), state_store.as_ref(), started_at).await {
                PrecheckGateOutcome::Proceed => {}
                PrecheckGateOutcome::SkipSilent { output, .. } => {
                    let run = ScheduledRun {
                        id: run_id,
                        task_id: task.id.clone(),
                        started_at,
                        finished_at: self.sink.now_ms(),
                        result: ScheduledRunResult::Silent,
                        output,
                        error: None,
                        chat_id: task.chat_id.clone(),
                        cancelled: None,
                        skip_reason: Some("precheck_silent".to_owned()),
                        by_hand: matches!(trigger, Some(ScheduledRunTrigger::Manual { .. })).then_some(true),
                    };
                    let run = match self.sink.record_run(run).await {
                        Ok(recorded) => recorded,
                        Err(failure) => {
                            Self::lock(&self.cancels).remove(&task.id);
                            return Err(failure);
                        }
                    };
                    self.sink.broadcast_run(&task.id, &run);
                    Self::lock(&self.cancels).remove(&task.id);
                    return Ok(run);
                }
                PrecheckGateOutcome::Error { error: err, unavailable } => {
                    let bounded: String = err.chars().take(4_096).collect();
                    let run = ScheduledRun {
                        id: run_id,
                        task_id: task.id.clone(),
                        started_at,
                        finished_at: self.sink.now_ms(),
                        result: if unavailable { ScheduledRunResult::Skipped } else { ScheduledRunResult::Error },
                        output: if unavailable { bounded.clone() } else { String::new() },
                        error: Some(bounded),
                        chat_id: task.chat_id.clone(),
                        cancelled: None,
                        skip_reason: None,
                        by_hand: matches!(trigger, Some(ScheduledRunTrigger::Manual { .. })).then_some(true),
                    };
                    let run = match self.sink.record_run(run).await {
                        Ok(recorded) => recorded,
                        Err(failure) => {
                            Self::lock(&self.cancels).remove(&task.id);
                            return Err(failure);
                        }
                    };
                    if run.result != ScheduledRunResult::Skipped {
                        self.sink
                            .report_scheduled_task_ran(analytics_trigger(trigger.as_ref()), counted_result(run.result));
                        if let Some(body) = run.error.as_deref() {
                            self.sink.notify(&task, body, run.chat_id.as_deref());
                        }
                    }
                    self.sink.broadcast_run(&task.id, &run);
                    Self::lock(&self.cancels).remove(&task.id);
                    return Ok(run);
                }
                PrecheckGateOutcome::Wake { event_text, next_record, done } => {
                    effective_event_text = Some(match effective_event_text {
                        Some(existing) if !existing.is_empty() => format!("{existing}\n\n{event_text}"),
                        _ => event_text,
                    });
                    pending_precheck_commit = Some(PendingPrecheckCommit { runner, state_store, next_record, done });
                }
            }
        }

        let mut cancelled_rx = cancel_rx.clone();
        let delivery = Arc::clone(&self.delivery);
        let delivery_task = task.clone();
        let delivery_options = TaskRunDeliveryOptions {
            trigger: trigger.clone(),
            event_text: effective_event_text,
            cancel: Some(cancel_rx.clone()),
        };
        let (mut result, mut chat_id, mut output, mut error, mut stopped, mut skip_reason) =
            (ScheduledRunResult::Error, None, String::new(), None, false, None);
        // A cancelled run settles at once: the scheduler may be waiting for it (pause, delete,
        // edit, the kill switch), so it must not wait on the chat to stop its turn.
        let delivered = tokio::select! {
            outcome = delivery.deliver(delivery_task, delivery_options) => outcome,
            Ok(_) = cancelled_rx.wait_for(|cancelled| *cancelled) => {
                Err("Scheduled task was cancelled.".to_owned())
            }
        };
        match delivered {
            Ok(
                TaskRunOutcome::Ran { chat_id: id, execution } | TaskRunOutcome::FellBack { chat_id: id, execution },
            ) => {
                chat_id = Some(id);
                result = execution.result;
                output = execution.output;
                error = execution.error;
                stopped = execution.cancelled;
            }
            Ok(TaskRunOutcome::Skipped { reason, chat_id: id, output: text }) => {
                chat_id = Some(id);
                result = ScheduledRunResult::Skipped;
                output = text;
                skip_reason = Some(
                    match reason {
                        TaskRunSkipReason::ChatBusy => "chat_busy",
                        TaskRunSkipReason::ChatBudget => "chat_budget",
                    }
                    .to_owned(),
                );
            }
            Err(cause) => {
                error = Some(cause.chars().take(4_096).collect());
                if *cancel_rx.borrow() {
                    result = ScheduledRunResult::Blocked;
                }
            }
        }
        let cancelled = *cancel_rx.borrow() || stopped;
        let run = ScheduledRun {
            id: run_id,
            task_id: task.id.clone(),
            started_at,
            finished_at: self.sink.now_ms(),
            result,
            output,
            error,
            chat_id,
            cancelled: (result == ScheduledRunResult::Blocked && cancelled).then_some(true),
            skip_reason,
            // TS `...(trigger?.kind === "manual" ? { byHand: true } : {})`.
            by_hand: matches!(trigger, Some(ScheduledRunTrigger::Manual { .. })).then_some(true),
        };
        let run = match self.sink.record_run(run).await {
            Ok(recorded) => recorded,
            Err(failure) => {
                Self::lock(&self.cancels).remove(&task.id);
                return Err(failure);
            }
        };
        if let Some(PendingPrecheckCommit { runner, state_store, next_record, done }) = pending_precheck_commit
            && matches!(run.result, ScheduledRunResult::Success | ScheduledRunResult::Silent)
            && !cancelled
        {
            drop(state_store.save(&task.id, &next_record));
            if done {
                runner.complete_task(&task.id, run.finished_at).await;
            }
        }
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
}

/// The one `scheduled_task_ran` a finished run owes, for sinks that report through
/// `aiden_analytics` (`scheduled_task_ran` in `events.rs`).
pub fn scheduled_task_ran_props(trigger: &str, result: &str) -> aiden_json::Object {
    let mut props = aiden_json::Object::new();
    props.insert("trigger", aiden_json::Value::from(trigger));
    props.insert("result", aiden_json::Value::from(result));
    props
}
