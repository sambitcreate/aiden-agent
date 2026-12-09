//! port-of: main/services/schedule-notification.test.ts

use std::sync::{Arc, Mutex};

use aiden_schedule::{
    ScheduledNotificationDependencies, ScheduledNotificationErrorStage, ScheduledNotificationHandle, ScheduledTask,
    ScheduledTaskMode, ScheduledTaskPermission, show_scheduled_notification,
    show_scheduled_notification_with_navigation,
};

fn sample_task(notify: bool) -> ScheduledTask {
    ScheduledTask {
        id: "task-1".to_owned(),
        name: "Daily brief".to_owned(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".to_owned(),
        timezone: "UTC".to_owned(),
        next_run_at: None,
        last_run_at: None,
        workspace_id: None,
        provider_id: None,
        model: None,
        provider_fingerprint: None,
        prompt: None,
        script: None,
        script_binding: None,
        permission: ScheduledTaskPermission::ReadOnly,
        mcp_server_ids: None,
        mcp_server_bindings: None,
        execution_profile: None,
        web_search_enabled: false,
        chat_id: None,
        origin_chat_id: None,
        trigger: None,
        bot_id: None,
        notify,
        last_result: None,
        last_error: None,
        failure_paused_at: None,
        created_at: 1,
        updated_at: 1,
    }
}

type ClickList = Arc<Mutex<Vec<Box<dyn Fn() + Send + Sync>>>>;

type CallLog = Arc<Mutex<Vec<&'static str>>>;

struct FakeHandle {
    fail_on: Option<&'static str>,
    clicks: ClickList,
    shown: Arc<Mutex<usize>>,
    calls: CallLog,
}

impl ScheduledNotificationHandle for FakeHandle {
    fn on_click(&mut self, listener: Box<dyn Fn() + Send + Sync>) -> Result<(), String> {
        self.calls.lock().unwrap().push("subscribe");
        if self.fail_on == Some("subscribe") {
            return Err("synthetic subscribe failure".to_owned());
        }
        self.clicks.lock().unwrap().push(listener);
        Ok(())
    }
    fn show(&mut self) -> Result<(), String> {
        self.calls.lock().unwrap().push("show");
        if self.fail_on == Some("show") {
            return Err("synthetic show failure".to_owned());
        }
        *self.shown.lock().unwrap() += 1;
        Ok(())
    }
}

struct FakeDeps {
    supported: bool,
    fail_on: Option<&'static str>,
    fail_on_error: bool,
    probes: Arc<Mutex<usize>>,
    creates: Arc<Mutex<usize>>,
    captured: Arc<Mutex<Option<(String, String)>>>,
    clicks: ClickList,
    shown: Arc<Mutex<usize>>,
    errors: Arc<Mutex<Vec<String>>>,
    /// Every step reached, in order (TS `calls`).
    calls: CallLog,
    /// How `open_chat` fails: `"throw"` panics, `"reject"` returns an error.
    navigation: Option<&'static str>,
    /// The stage each reported error came from.
    stages: Arc<Mutex<Vec<ScheduledNotificationErrorStage>>>,
}

impl FakeDeps {
    fn new() -> Self {
        Self {
            supported: true,
            fail_on: None,
            fail_on_error: false,
            probes: Arc::new(Mutex::new(0)),
            creates: Arc::new(Mutex::new(0)),
            captured: Arc::new(Mutex::new(None)),
            clicks: Arc::new(Mutex::new(Vec::new())),
            shown: Arc::new(Mutex::new(0)),
            errors: Arc::new(Mutex::new(Vec::new())),
            calls: Arc::new(Mutex::new(Vec::new())),
            navigation: None,
            stages: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl ScheduledNotificationDependencies for FakeDeps {
    fn is_supported(&self) -> Result<bool, String> {
        *self.probes.lock().unwrap() += 1;
        self.calls.lock().unwrap().push("support");
        if self.fail_on == Some("support") {
            return Err("synthetic support failure".to_owned());
        }
        Ok(self.supported)
    }
    fn create(&self, title: &str, body: &str) -> Result<Box<dyn ScheduledNotificationHandle>, String> {
        *self.creates.lock().unwrap() += 1;
        self.calls.lock().unwrap().push("create");
        if self.fail_on == Some("create") {
            return Err("synthetic create failure".to_owned());
        }
        *self.captured.lock().unwrap() = Some((title.to_owned(), body.to_owned()));
        Ok(Box::new(FakeHandle {
            fail_on: self.fail_on,
            clicks: Arc::clone(&self.clicks),
            shown: Arc::clone(&self.shown),
            calls: Arc::clone(&self.calls),
        }))
    }
    fn open_chat(&self, _chat_id: &str) -> Result<(), String> {
        match self.navigation {
            Some("throw") => panic!("synthetic navigation throw"),
            Some("reject") => Err("synthetic navigation reject".to_owned()),
            _ => Ok(()),
        }
    }
    fn on_error(&self, stage: ScheduledNotificationErrorStage, error: &str) -> Result<(), String> {
        if self.fail_on_error {
            return Err("synthetic logger failure".to_owned());
        }
        self.stages.lock().unwrap().push(stage);
        self.errors.lock().unwrap().push(error.to_owned());
        Ok(())
    }
}

/// ts: notification truncates output and opens the dedicated chat on click
#[test]
fn notification_truncates_output_and_opens_chat_on_click() {
    let deps = FakeDeps::new();
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let opened_c = Arc::clone(&opened);
    let body = format!("  {}  ", "result ".repeat(30));
    let ok = show_scheduled_notification(
        &sample_task(true),
        &body,
        Some("chat-1"),
        &deps,
        Some(Box::new(move || opened_c.lock().unwrap().push("chat-1".to_owned()))),
    );
    assert!(ok);
    let (title, shown_body) = deps.captured.lock().unwrap().clone().unwrap();
    assert_eq!(title, "Daily brief");
    assert_eq!(shown_body.len(), 120);
    deps.clicks.lock().unwrap()[0]();
    assert_eq!(*opened.lock().unwrap(), vec!["chat-1"]);
}

/// ts: notification honors task opt-out and platform support
#[test]
fn notification_honors_opt_out_and_platform_support() {
    let mut deps = FakeDeps::new();
    assert!(!show_scheduled_notification(&sample_task(false), "done", Some("chat-1"), &deps, None));
    deps.supported = false;
    assert!(!show_scheduled_notification(&sample_task(true), "done", Some("chat-1"), &deps, None));
    assert_eq!(*deps.creates.lock().unwrap(), 0);
}

/// ts: notification ${stage} failure cannot interrupt recorded run completion
#[test]
fn notification_stage_failure_cannot_interrupt_recorded_run_completion() {
    for stage in ["support", "create", "subscribe", "show"] {
        let mut deps = FakeDeps::new();
        deps.fail_on = Some(stage);
        let shown = show_scheduled_notification(
            &sample_task(true),
            "saved result",
            Some("chat-1"),
            &deps,
            Some(Box::new(|| panic!("must not navigate without a click"))),
        );
        assert!(!shown, "{stage}");
        assert_eq!(*deps.errors.lock().unwrap(), vec![format!("synthetic {stage} failure")], "{stage}");
        assert_eq!(deps.calls.lock().unwrap().last().copied(), Some(stage), "{stage}");
    }
}

/// ts: notification click contains navigation ${kind}
#[test]
fn notification_click_contains_navigation_failure() {
    for kind in ["throw", "reject"] {
        let mut deps = FakeDeps::new();
        deps.navigation = Some(kind);
        let deps = Arc::new(deps);
        assert!(show_scheduled_notification_with_navigation(
            &sample_task(true),
            "done",
            Some("chat-1"),
            Arc::clone(&deps)
        ));
        let clicks = Arc::clone(&deps.clicks);
        let click = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| clicks.lock().unwrap()[0]()));
        assert!(click.is_ok(), "the click handler does not throw ({kind})");
        assert_eq!(*deps.errors.lock().unwrap(), vec![format!("synthetic navigation {kind}")], "{kind}");
        assert_eq!(*deps.stages.lock().unwrap(), vec![ScheduledNotificationErrorStage::Navigation], "{kind}");
    }
}

/// ts: notification diagnostics cannot turn delivery failure into a task failure
#[test]
fn notification_diagnostics_failure_contained() {
    let mut deps = FakeDeps::new();
    deps.fail_on = Some("create");
    deps.fail_on_error = true;
    assert!(!show_scheduled_notification(&sample_task(true), "done", Some("chat-1"), &deps, None));
}

/// ts: opt-out does not probe platform support and missing chat does not register a click
#[test]
fn opt_out_does_not_probe_and_missing_chat_does_not_subscribe() {
    let deps = FakeDeps::new();
    assert!(!show_scheduled_notification(&sample_task(false), "done", None, &deps, None));
    assert_eq!(*deps.probes.lock().unwrap(), 0);
    assert!(show_scheduled_notification(&sample_task(true), "done", None, &deps, None));
    assert_eq!(*deps.probes.lock().unwrap(), 1);
    assert_eq!(deps.clicks.lock().unwrap().len(), 0);
    assert_eq!(*deps.shown.lock().unwrap(), 1);
}

// ── Real execution (`createScheduleExecution`) ──────────────────────────────────────────────
//
// TS bundles the real `schedule-execution.ts` and replaces only its external ports (the script
// runner, the platform notification, the chat store). The port below is the same seam: the chat
// or script work a run does is a port, while the run assembly, the record, the analytics count,
// the notification and the `schedule:updated` broadcast are the real `ScheduledTaskExecution`.

use aiden_schedule::chat_delivery::{ScheduledRunTrigger, TaskRunDeliveryOptions, TaskRunExecution, TaskRunOutcome};
use aiden_schedule::execution::{ScheduleExecutionSink, ScheduleRunDelivery, ScheduledExecutionOptions};
use aiden_schedule::{
    ScheduledRun, ScheduledRunResult, ScheduledTaskExecution, notify_scheduled_run, scheduled_task_ran_props,
};
use async_trait::async_trait;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What the script port does for the next run (TS `runBoundScheduledScript`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptOutcome {
    Success,
    Failure,
    Silent,
    Cancelled,
}

/// The chat/script work of a run, with the harness's script port.
struct FakeDelivery {
    outcome: Mutex<ScriptOutcome>,
    /// One permit per started run (`Semaphore`, so a start is never missed by a late waiter).
    started: Arc<tokio::sync::Semaphore>,
}

#[async_trait]
impl ScheduleRunDelivery for FakeDelivery {
    async fn deliver(&self, _task: ScheduledTask, options: TaskRunDeliveryOptions) -> Result<TaskRunOutcome, String> {
        let outcome = *self.outcome.lock().unwrap();
        self.started.add_permits(1);
        // A cancelled run settles at once, as the real delivery does when its turn is stopped.
        if let Some(cancel) = options.cancel.clone() {
            let mut cancel = cancel;
            let cancelled = tokio::select! {
                _ = async {
                    while !*cancel.borrow() {
                        if cancel.changed().await.is_err() {
                            break;
                        }
                    }
                } => true,
                _ = tokio::task::yield_now() => false,
            };
            if cancelled {
                return Err("Scheduled task was cancelled.".to_owned());
            }
        }
        Ok(TaskRunOutcome::Ran {
            chat_id: "chat-1".to_owned(),
            execution: match outcome {
                ScriptOutcome::Success => TaskRunExecution {
                    result: ScheduledRunResult::Success,
                    output: "completed output".to_owned(),
                    error: None,
                    cancelled: false,
                },
                ScriptOutcome::Failure => TaskRunExecution {
                    result: ScheduledRunResult::Error,
                    output: String::new(),
                    error: Some("synthetic script failure".to_owned()),
                    cancelled: false,
                },
                ScriptOutcome::Silent => TaskRunExecution {
                    result: ScheduledRunResult::Silent,
                    output: String::new(),
                    error: None,
                    cancelled: false,
                },
                ScriptOutcome::Cancelled => TaskRunExecution {
                    result: ScheduledRunResult::Blocked,
                    output: String::new(),
                    error: Some("Scheduled task was cancelled.".to_owned()),
                    cancelled: true,
                },
            },
        })
    }
}

/// The platform notification port: `create` or `show` fails on demand (TS's `Notification`).
struct FailingNotification {
    failure: Option<&'static str>,
}

struct FailingHandle {
    failure: Option<&'static str>,
}

impl ScheduledNotificationHandle for FailingHandle {
    fn on_click(&mut self, _listener: Box<dyn Fn() + Send + Sync>) -> Result<(), String> {
        Ok(())
    }
    fn show(&mut self) -> Result<(), String> {
        match self.failure {
            Some("show") => Err("synthetic notification failure: PRIVATE_DETAIL".to_owned()),
            _ => Ok(()),
        }
    }
}

impl ScheduledNotificationDependencies for FailingNotification {
    fn is_supported(&self) -> Result<bool, String> {
        Ok(true)
    }
    fn create(&self, _title: &str, _body: &str) -> Result<Box<dyn ScheduledNotificationHandle>, String> {
        match self.failure {
            Some("create") => Err("synthetic notification failure: PRIVATE_DETAIL".to_owned()),
            _ => Ok(Box::new(FailingHandle { failure: self.failure })),
        }
    }
    fn open_chat(&self, _chat_id: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Broadcast {
    task_id: String,
    run_id: String,
}

/// The store, analytics, notification, broadcast and warning side of a run (the real ports).
struct RecordingSink {
    records: Mutex<Vec<ScheduledRun>>,
    broadcasts: Mutex<Vec<Broadcast>>,
    warnings: Mutex<Vec<String>>,
    counted: Mutex<Vec<(String, String)>>,
    notification_failure: Option<&'static str>,
    now: AtomicUsize,
}

impl RecordingSink {
    fn new(notification_failure: Option<&'static str>) -> Self {
        Self {
            records: Mutex::new(Vec::new()),
            broadcasts: Mutex::new(Vec::new()),
            warnings: Mutex::new(Vec::new()),
            counted: Mutex::new(Vec::new()),
            notification_failure,
            now: AtomicUsize::new(1_000),
        }
    }
}

#[async_trait]
impl ScheduleExecutionSink for RecordingSink {
    async fn record_run(&self, run: ScheduledRun) -> Result<ScheduledRun, String> {
        self.records.lock().unwrap().push(run.clone());
        Ok(run)
    }

    fn broadcast_run(&self, task_id: &str, run: &ScheduledRun) {
        self.broadcasts.lock().unwrap().push(Broadcast { task_id: task_id.to_owned(), run_id: run.id.clone() });
    }

    fn notify(&self, task: &ScheduledTask, body: &str, chat_id: Option<&str>) {
        let deps = FailingNotification { failure: self.notification_failure };
        let warnings = &self.warnings;
        notify_scheduled_run(task, body, chat_id, &deps, &|message: &str| {
            warnings.lock().unwrap().push(message.to_owned());
        });
    }

    fn warn(&self, message: &str) {
        self.warnings.lock().unwrap().push(message.to_owned());
    }

    fn report_scheduled_task_ran(&self, trigger: &str, result: &str) {
        // The props the real `scheduled_task_ran` event carries.
        let props = scheduled_task_ran_props(trigger, result);
        let trigger = props.get("trigger").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let result = props.get("result").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        self.counted.lock().unwrap().push((trigger, result));
    }

    fn now_ms(&self) -> i64 {
        self.now.fetch_add(1, Ordering::SeqCst) as i64
    }
}

fn script_task(notify: bool) -> ScheduledTask {
    let mut task = sample_task(notify);
    task.mode = ScheduledTaskMode::Script;
    task.permission = ScheduledTaskPermission::Full;
    task.script = Some("/synthetic/script.sh".to_owned());
    task
}

fn execution(
    outcome: ScriptOutcome,
    notification_failure: Option<&'static str>,
) -> (Arc<FakeDelivery>, Arc<RecordingSink>, ScheduledTaskExecution) {
    let delivery =
        Arc::new(FakeDelivery { outcome: Mutex::new(outcome), started: Arc::new(tokio::sync::Semaphore::new(0)) });
    let sink = Arc::new(RecordingSink::new(notification_failure));
    let ids = Arc::new(AtomicUsize::new(0));
    let execution = ScheduledTaskExecution::new(
        Arc::clone(&delivery) as Arc<dyn ScheduleRunDelivery>,
        Arc::clone(&sink) as Arc<dyn ScheduleExecutionSink>,
        Arc::new(move || {
            let next = ids.fetch_add(1, Ordering::SeqCst) + 1;
            format!("run-{next}")
        }),
    );
    (delivery, sink, execution)
}

/// ts: real execution preserves completed run and broadcast after notification ${failure} failure
#[tokio::test]
async fn real_execution_preserves_completed_run_after_notification_failure() {
    for failure in ["create", "show"] {
        let (_delivery, sink, execution) = execution(ScriptOutcome::Success, Some(failure));
        let run = execution
            .run(script_task(true), ScheduledExecutionOptions::default())
            .await
            .expect("a notification failure must not fail the run");
        assert_eq!(run.result, ScheduledRunResult::Success);
        assert_eq!(run.output, "completed output");
        assert_eq!(sink.records.lock().unwrap().len(), 1);
        assert_eq!(
            *sink.broadcasts.lock().unwrap(),
            vec![Broadcast { task_id: "task-1".to_owned(), run_id: run.id.clone() }]
        );
        assert_eq!(*sink.warnings.lock().unwrap(), vec!["Scheduled notification delivery failed.".to_owned()]);

        // A second run is admitted: the first run released its active controller.
        let second = execution
            .run(script_task(false), ScheduledExecutionOptions::default())
            .await
            .expect("the controller must be released after a finished run");
        assert_eq!(second.result, ScheduledRunResult::Success);
        assert_eq!(sink.records.lock().unwrap().len(), 2);
        assert_eq!(sink.warnings.lock().unwrap().len(), 1);
    }
}

/// ts: real execution preserves task errors and silent results independently of delivery
#[tokio::test]
async fn real_execution_preserves_task_errors_and_silent_results() {
    let (_delivery, failed, failing_execution) = execution(ScriptOutcome::Failure, Some("show"));
    let run = failing_execution.run(script_task(true), ScheduledExecutionOptions::default()).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error);
    assert_eq!(run.error.as_deref(), Some("synthetic script failure"));
    assert_eq!(failed.records.lock().unwrap().len(), 1);
    assert_eq!(failed.warnings.lock().unwrap().len(), 1);

    let (_delivery, silent, silent_execution) = execution(ScriptOutcome::Silent, Some("create"));
    let silent_run = silent_execution.run(script_task(true), ScheduledExecutionOptions::default()).await.unwrap();
    assert_eq!(silent_run.result, ScheduledRunResult::Silent);
    assert_eq!(silent.records.lock().unwrap().len(), 1);
    // A silent run shows no notification, so no delivery failure is reported either.
    assert!(silent.warnings.lock().unwrap().is_empty());
    assert_eq!(silent.broadcasts.lock().unwrap().len(), 1);
}

/// ts: a finished task run counts once by its result and what started it
#[tokio::test]
async fn finished_run_counts_once_by_result_and_trigger() {
    let (_delivery, manual, manual_execution) = execution(ScriptOutcome::Success, None);
    manual_execution
        .run(
            script_task(true),
            ScheduledExecutionOptions {
                trigger: Some(ScheduledRunTrigger::Manual { key: "run-1".to_owned() }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(*manual.counted.lock().unwrap(), vec![("manual".to_owned(), "success".to_owned())]);

    let (_delivery, automatic, automatic_execution) = execution(ScriptOutcome::Failure, None);
    automatic_execution
        .run(
            script_task(true),
            ScheduledExecutionOptions {
                trigger: Some(ScheduledRunTrigger::Automatic { fire_time: 1 }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(*automatic.counted.lock().unwrap(), vec![("automatic".to_owned(), "failed".to_owned())]);

    let (_delivery, silent, silent_execution) = execution(ScriptOutcome::Silent, None);
    silent_execution
        .run(
            script_task(true),
            ScheduledExecutionOptions {
                trigger: Some(ScheduledRunTrigger::Manual { key: "run-3".to_owned() }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(*silent.counted.lock().unwrap(), vec![("manual".to_owned(), "silent".to_owned())]);
}

/// ts: a cancelled task run is not counted
#[tokio::test]
async fn cancelled_run_is_not_counted() {
    let (delivery, sink, runner) = execution(ScriptOutcome::Cancelled, None);
    let runner = Arc::new(runner);
    let cancel_runner = Arc::clone(&runner);
    let task = script_task(true);
    let task_id = task.id.clone();
    let started = Arc::clone(&delivery.started);
    let cancelled = tokio::spawn(async move {
        drop(started.acquire().await);
        cancel_runner.cancel(&task_id);
    });
    let run = runner.run(task, ScheduledExecutionOptions::default()).await.unwrap();
    cancelled.await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Blocked);
    assert!(sink.counted.lock().unwrap().is_empty(), "a stop is neither a success nor a failure");
}
