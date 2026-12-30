//! port-of: main/services/schedule-notification.test.ts

use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};

use aiden_schedule::bot_delivery::{
    BotDeliveryDeps, BotDeliveryFunnel, BotDeliveryInput, BotDeliveryOutcome, bot_chat_path,
};
use aiden_schedule::bot_routine::{BotRoutineHost, BotRoutineReply, BotRoutineSendInput, BotRoutineSubmission};
use aiden_schedule::{
    ScheduledNotificationDependencies, ScheduledNotificationErrorStage, ScheduledNotificationHandle, ScheduledTask,
    ScheduledTaskMode, ScheduledTaskPermission, show_scheduled_notification,
    show_scheduled_notification_with_navigation,
};
use serde_json::{Value, json};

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
        routine_schedule: None,
        pending_routine_fires: None,
        enabled_at: None,
        source_proposal_id: None,
        wake_up: None,
        notify,
        last_result: None,
        last_error: None,
        failure_paused_at: None,
        created_at: 1,
        updated_at: 1,
        ..ScheduledTask::default()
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
    previews: bool,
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
            previews: true,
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
    fn previews_enabled(&self) -> bool {
        self.previews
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
    // Cut between words since #1197 (schedule-notification.test.ts:64-68 at 949c8031c2).
    assert!(shown_body.chars().count() <= 120 && shown_body.ends_with("result…"), "{shown_body}");
    deps.clicks.lock().unwrap()[0]();
    assert_eq!(*opened.lock().unwrap(), vec!["chat-1"]);
}

/// rust-only (a main v0.75 title): notification hides body text when previewsEnabled is false
#[test]
fn notification_hides_its_text_with_previews_off() {
    let deps = FakeDeps { previews: false, ..FakeDeps::new() };
    let payroll = ScheduledTask { name: "Payroll sync".into(), ..sample_task(true) };
    assert!(show_scheduled_notification(&payroll, "Transferred $48,000 to account 9912", Some("chat-1"), &deps, None));
    let shown = deps.captured.lock().unwrap().clone().unwrap();
    assert_eq!(shown, ("Payroll sync".to_owned(), "New update in chat".to_owned()));
}

/// rust-only: a key in the task's name or in its result never reaches the banner
#[test]
fn a_key_in_the_name_or_the_result_never_reaches_the_banner() {
    let deps = FakeDeps::new();
    let key = "ghp_1234567890abcdef1234567890abcdef1234";
    let named = ScheduledTask { name: format!("Deploy {key}"), ..sample_task(true) };
    assert!(show_scheduled_notification(&named, &format!("**Done** with `{key}`"), None, &deps, None));
    let (title, body) = deps.captured.lock().unwrap().clone().unwrap();
    assert!(!title.contains("1234567890") && title.starts_with("Deploy ["), "{title}");
    assert!(!body.contains("1234567890") && body.starts_with("Done with ["), "{body}");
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
    fn previews_enabled(&self) -> bool {
        true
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
    warnings: Arc<Mutex<Vec<String>>>,
    counted: Mutex<Vec<(String, String)>>,
    notification_failure: Option<&'static str>,
    now: AtomicUsize,
}

impl RecordingSink {
    fn new(notification_failure: Option<&'static str>) -> Self {
        Self {
            records: Mutex::new(Vec::new()),
            broadcasts: Mutex::new(Vec::new()),
            warnings: Arc::default(),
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
        let deps = Arc::new(FailingNotification { failure: self.notification_failure });
        let warnings = Arc::clone(&self.warnings);
        let warn = Arc::new(move |message: &str| warnings.lock().unwrap().push(message.to_owned()));
        notify_scheduled_run(task, body, chat_id, deps, warn);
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

// ── Bot routine notification + delivery harness (`executionHarness`) ────────────────────────

struct BotExecutionHarness {
    execution: ScheduledTaskExecution,
    records: Arc<Mutex<Vec<ScheduledRun>>>,
    clicks: ClickList,
    navigations: Arc<Mutex<Vec<String>>>,
    broadcasts: Arc<Mutex<Vec<(String, Value)>>>,
    peer_ownership_checks: Arc<Mutex<Vec<(String, String)>>>,
    profile: Arc<Mutex<Option<std::path::PathBuf>>>,
}

impl BotExecutionHarness {
    fn cleanup(&self) {
        if let Some(path) = self.profile.lock().unwrap().take() {
            drop(std::fs::remove_dir_all(path));
        }
    }
}

struct NotificationDeps {
    clicks: ClickList,
    navigations: Arc<Mutex<Vec<String>>>,
}

struct NotificationHandle {
    clicks: ClickList,
}

impl ScheduledNotificationHandle for NotificationHandle {
    fn on_click(&mut self, listener: Box<dyn Fn() + Send + Sync>) -> Result<(), String> {
        self.clicks.lock().unwrap().push(listener);
        Ok(())
    }
    fn show(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl ScheduledNotificationDependencies for NotificationDeps {
    fn is_supported(&self) -> Result<bool, String> {
        Ok(true)
    }
    fn create(&self, _title: &str, _body: &str) -> Result<Box<dyn ScheduledNotificationHandle>, String> {
        Ok(Box::new(NotificationHandle { clicks: Arc::clone(&self.clicks) }))
    }
    fn previews_enabled(&self) -> bool {
        true
    }
    fn open_chat(&self, chat_id: &str) -> Result<(), String> {
        self.navigations.lock().unwrap().push(bot_chat_path(chat_id));
        Ok(())
    }
}

struct FunnelDeps {
    clicks: ClickList,
    navigations: Arc<Mutex<Vec<String>>>,
    peer_ownership_checks: Arc<Mutex<Vec<(String, String)>>>,
    profile: Arc<Mutex<Option<std::path::PathBuf>>>,
    peer_owns_final: bool,
    clock: AtomicI64,
    next_dir: AtomicUsize,
}

#[async_trait]
impl BotDeliveryDeps for FunnelDeps {
    fn profile_dir(&self) -> std::path::PathBuf {
        let mut slot = self.profile.lock().unwrap();
        if let Some(path) = slot.as_ref() {
            return path.clone();
        }
        let sequence = self.next_dir.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("aiden-schedule-notification-{}-{sequence}", std::process::id()));
        drop(std::fs::create_dir_all(&path));
        *slot = Some(path.clone());
        path
    }
    async fn owns_peer_final(&self, bot_id: &str, request_id: &str) -> Result<bool, String> {
        self.peer_ownership_checks.lock().unwrap().push((bot_id.to_owned(), request_id.to_owned()));
        Ok(self.peer_owns_final)
    }
    async fn mac(&self, input: &BotDeliveryInput) -> Result<(), String> {
        // funnel-main.ts: a routine result keeps the routine's own banner; clicking opens the
        // Bot's chat, not its Profile.
        let Some(task) = input.routine_task.as_ref() else { return Ok(()) };
        let deps =
            Arc::new(NotificationDeps { clicks: Arc::clone(&self.clicks), navigations: Arc::clone(&self.navigations) });
        let _ = show_scheduled_notification_with_navigation(task, &input.body, Some(input.bot_id.as_str()), deps);
        Ok(())
    }
    fn now_ms(&self) -> i64 {
        self.clock.fetch_add(1, Ordering::SeqCst)
    }
}

struct SyntheticBotHost {
    funnel: Arc<BotDeliveryFunnel<FunnelDeps>>,
    broadcasts: Arc<Mutex<Vec<(String, Value)>>>,
}

#[async_trait]
impl BotRoutineHost for SyntheticBotHost {
    async fn state(&self, _bot_id: &str) -> Result<String, String> {
        Ok("idle".to_owned())
    }
    async fn send(&self, _bot_id: &str, _input: BotRoutineSendInput) -> Result<BotRoutineSubmission, String> {
        Ok(BotRoutineSubmission { submission_id: "7".to_owned(), deduped: false })
    }
    async fn await_reply(&self, _bot_id: &str, _submission_id: &str) -> Result<BotRoutineReply, String> {
        Ok(BotRoutineReply::Completed { text: "Your week looks calm.".to_owned() })
    }
    async fn mark_silent(&self, _bot_id: &str, _submission_id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn deliver(&self, input: BotDeliveryInput) -> Result<BotDeliveryOutcome, String> {
        self.funnel.deliver(input).await
    }
    fn broadcast(&self, payload: Value) {
        self.broadcasts.lock().unwrap().push(("bots:changed".to_owned(), payload));
    }
}

struct NoChatDelivery;

#[async_trait]
impl ScheduleRunDelivery for NoChatDelivery {
    async fn deliver(&self, _task: ScheduledTask, _options: TaskRunDeliveryOptions) -> Result<TaskRunOutcome, String> {
        Err("a Bot routine must not use chat delivery".to_owned())
    }
}

struct BotExecutionSink {
    records: Arc<Mutex<Vec<ScheduledRun>>>,
    warnings: Arc<Mutex<Vec<String>>>,
    clock: AtomicI64,
}

#[async_trait]
impl ScheduleExecutionSink for BotExecutionSink {
    async fn record_run(&self, run: ScheduledRun) -> Result<ScheduledRun, String> {
        self.records.lock().unwrap().push(run.clone());
        Ok(run)
    }
    fn broadcast_run(&self, _task_id: &str, _run: &ScheduledRun) {}
    fn notify(&self, _task: &ScheduledTask, _body: &str, _chat_id: Option<&str>) {}
    fn warn(&self, message: &str) {
        self.warnings.lock().unwrap().push(message.to_owned());
    }
    fn report_scheduled_task_ran(&self, _trigger: &str, _result: &str) {}
    fn now_ms(&self) -> i64 {
        self.clock.fetch_add(1, Ordering::SeqCst)
    }
}

fn execution_harness(peer_owns_final: bool) -> BotExecutionHarness {
    let records = Arc::new(Mutex::new(Vec::new()));
    let clicks = Arc::new(Mutex::new(Vec::new()));
    let navigations = Arc::new(Mutex::new(Vec::new()));
    let broadcasts = Arc::new(Mutex::new(Vec::new()));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let peer_ownership_checks = Arc::new(Mutex::new(Vec::new()));
    let profile = Arc::new(Mutex::new(None));
    let funnel_deps = Arc::new(FunnelDeps {
        clicks: Arc::clone(&clicks),
        navigations: Arc::clone(&navigations),
        peer_ownership_checks: Arc::clone(&peer_ownership_checks),
        profile: Arc::clone(&profile),
        peer_owns_final,
        clock: AtomicI64::new(1_800_000_000_000),
        next_dir: AtomicUsize::new(0),
    });
    let funnel = Arc::new(BotDeliveryFunnel::new(funnel_deps));
    let host = Arc::new(SyntheticBotHost { funnel, broadcasts: Arc::clone(&broadcasts) });
    let sink = Arc::new(BotExecutionSink {
        records: Arc::clone(&records),
        warnings: Arc::clone(&warnings),
        clock: AtomicI64::new(1_000),
    });
    let run_ids = Arc::new(AtomicUsize::new(0));
    let execution = ScheduledTaskExecution::new(
        Arc::new(NoChatDelivery),
        Arc::clone(&sink) as Arc<dyn ScheduleExecutionSink>,
        Arc::new(move || {
            let next = run_ids.fetch_add(1, Ordering::SeqCst) + 1;
            format!("run-{next}")
        }),
    );
    execution.set_bot_routine_host(host);
    BotExecutionHarness { execution, records, clicks, navigations, broadcasts, peer_ownership_checks, profile }
}

fn bot_task() -> ScheduledTask {
    ScheduledTask {
        id: "task-1".into(),
        name: "Daily brief".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".into(),
        timezone: "UTC".into(),
        prompt: Some("Check my week.".into()),
        permission: ScheduledTaskPermission::ReadOnly,
        bot_id: Some("bot:planner".into()),
        notify: true,
        created_at: 1,
        updated_at: 1,
        ..ScheduledTask::default()
    }
}

/// ts: clicking a Bot routine's notification opens that Bot's chat
#[tokio::test]
async fn clicking_a_bot_routines_notification_opens_that_bots_chat() {
    let h = execution_harness(false);
    let run = h.execution.run(bot_task(), ScheduledExecutionOptions::default()).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Success, "{:?}", run.error);
    assert_eq!(h.clicks.lock().unwrap().len(), 1, "the notification opens something when clicked");
    let checks = h.peer_ownership_checks.lock().unwrap().clone();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].0, "bot:planner");
    assert!(checks[0].1.starts_with("routine:task-1:manual-"), "{}", checks[0].1);
    let click = h.clicks.lock().unwrap().remove(0);
    click();
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(*h.navigations.lock().unwrap(), vec!["/bots/bot%3Aplanner/chat".to_owned()]);
    h.cleanup();
}

/// ts: a peer-owned routine final preserves run completion without an initial notification or delivery-log read
#[tokio::test]
async fn a_peer_owned_routine_final_preserves_run_completion_without_notification_or_log_read() {
    let h = execution_harness(true);
    assert!(h.profile.lock().unwrap().is_none(), "constructing the scheduler does not open a profile");
    assert!(h.peer_ownership_checks.lock().unwrap().is_empty());
    let run = h.execution.run(bot_task(), ScheduledExecutionOptions::default()).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Success, "{:?}", run.error);
    assert_eq!(run.output, "Your week looks calm.");
    assert_eq!(h.records.lock().unwrap().len(), 1);
    let broadcasts: Vec<Value> = h
        .broadcasts
        .lock()
        .unwrap()
        .iter()
        .filter(|(channel, _)| channel == "bots:changed")
        .map(|(_, payload)| payload.clone())
        .collect();
    assert_eq!(
        broadcasts,
        vec![json!({"taskId": "task-1", "botId": "bot:planner", "run": serde_json::to_value(&run).unwrap()})]
    );
    let checks = h.peer_ownership_checks.lock().unwrap().clone();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].0, "bot:planner");
    assert!(checks[0].1.starts_with("routine:task-1:manual-"), "{}", checks[0].1);
    assert!(h.clicks.lock().unwrap().is_empty());
    assert!(h.profile.lock().unwrap().is_none(), "the reserved peer final suppresses delivery before reading its log");
    h.cleanup();
}

/// What the rust-only routine cases script: a Bot that never answers, or a hand-off that fails.
struct ScriptedBotHost {
    answers: bool,
    delivers: bool,
    reply: BotRoutineReply,
}

#[async_trait]
impl BotRoutineHost for ScriptedBotHost {
    async fn state(&self, _bot_id: &str) -> Result<String, String> {
        Ok("idle".to_owned())
    }
    async fn send(&self, _bot_id: &str, _input: BotRoutineSendInput) -> Result<BotRoutineSubmission, String> {
        Ok(BotRoutineSubmission { submission_id: "7".to_owned(), deduped: false })
    }
    async fn await_reply(&self, _bot_id: &str, _submission_id: &str) -> Result<BotRoutineReply, String> {
        if !self.answers {
            std::future::pending::<()>().await;
        }
        Ok(self.reply.clone())
    }
    async fn mark_silent(&self, _bot_id: &str, _submission_id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn deliver(&self, _input: BotDeliveryInput) -> Result<BotDeliveryOutcome, String> {
        if self.delivers { Ok(BotDeliveryOutcome::Sent) } else { Err("EIO".to_owned()) }
    }
    fn broadcast(&self, _payload: Value) {}
}

#[derive(Default)]
struct SettlingSink {
    settled: Mutex<Vec<String>>,
}

#[async_trait]
impl ScheduleExecutionSink for SettlingSink {
    async fn record_run(&self, run: ScheduledRun) -> Result<ScheduledRun, String> {
        Ok(run)
    }
    fn broadcast_run(&self, _task_id: &str, _run: &ScheduledRun) {}
    fn notify(&self, _task: &ScheduledTask, _body: &str, _chat_id: Option<&str>) {}
    fn warn(&self, _message: &str) {}
    async fn settle_routine_fire(&self, _task_id: &str, request_id: &str) {
        self.settled.lock().unwrap().push(request_id.to_owned());
    }
    fn report_scheduled_task_ran(&self, _trigger: &str, _result: &str) {}
    fn now_ms(&self) -> i64 {
        1_000
    }
}

fn scripted_bot_execution(host: ScriptedBotHost) -> (Arc<ScheduledTaskExecution>, Arc<SettlingSink>) {
    let sink = Arc::new(SettlingSink::default());
    let execution = Arc::new(ScheduledTaskExecution::new(
        Arc::new(NoChatDelivery),
        Arc::clone(&sink) as Arc<dyn ScheduleExecutionSink>,
        Arc::new(|| "fallback-run".to_owned()),
    ));
    execution.set_bot_routine_host(Arc::new(host));
    (execution, sink)
}

fn scheduled_fire() -> ScheduledExecutionOptions {
    ScheduledExecutionOptions {
        trigger: Some(ScheduledRunTrigger::Automatic { fire_time: 900 }),
        ..ScheduledExecutionOptions::default()
    }
}

/// rust-only: pausing a routine (or quitting) ends its run at once and keeps the fire's receipt
#[tokio::test]
async fn a_cancelled_bot_routine_settles_without_waiting_for_the_bot() {
    let reply = BotRoutineReply::Completed { text: "never".to_owned() };
    let (execution, sink) = scripted_bot_execution(ScriptedBotHost { answers: false, delivers: true, reply });
    let runner = Arc::clone(&execution);
    let running = tokio::spawn(async move { runner.run(bot_task(), scheduled_fire()).await });
    while !execution.is_running("task-1") {
        tokio::task::yield_now().await;
    }
    assert!(execution.cancel("task-1"));
    let run = tokio::time::timeout(std::time::Duration::from_secs(5), running).await.unwrap().unwrap().unwrap();
    assert_eq!(run.result, ScheduledRunResult::Blocked);
    assert_eq!(run.error.as_deref(), Some("Routine was cancelled."));
    assert_eq!(run.id, "fallback-run", "the fire's own run id stays free for what the Bot answers");
    assert!(sink.settled.lock().unwrap().is_empty());
    assert!(!execution.is_running("task-1"));
}

/// rust-only: a finished routine gives up its receipt only once its result was handed over
#[tokio::test]
async fn a_bot_routine_keeps_its_receipt_until_its_result_is_delivered() {
    for delivers in [false, true] {
        let reply = BotRoutineReply::Completed { text: "Calm week.".to_owned() };
        let (execution, sink) = scripted_bot_execution(ScriptedBotHost { answers: true, delivers, reply });
        let run = execution.run(bot_task(), scheduled_fire()).await.unwrap();
        assert_eq!(run.result, ScheduledRunResult::Success);
        assert_eq!(run.id, "routine:task-1:900");
        let expected: Vec<String> = if delivers { vec!["routine:task-1:900".to_owned()] } else { Vec::new() };
        assert_eq!(*sink.settled.lock().unwrap(), expected, "delivers: {delivers}");
    }
}

/// rust-only: a provider error never carries a credential into the run or the notification
#[tokio::test]
async fn a_failed_bot_routine_withholds_credentials_in_its_error() {
    let reply = BotRoutineReply::Failed {
        error: "model_error".to_owned(),
        detail: Some("Incorrect API key provided: sk-abcdefghijklmnop".to_owned()),
    };
    let (execution, _sink) = scripted_bot_execution(ScriptedBotHost { answers: true, delivers: true, reply });
    let run = execution.run(bot_task(), scheduled_fire()).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error);
    assert_eq!(run.error.as_deref(), Some("Incorrect API key provided: [redacted]"));
}

/// A chat whose turn takes a while to stop, as the desktop's does.
struct SlowToStopChat {
    chat_ready: Arc<tokio::sync::Semaphore>,
    stopped: Arc<tokio::sync::Semaphore>,
    lines: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl ScheduleRunDelivery for SlowToStopChat {
    async fn deliver(&self, _task: ScheduledTask, options: TaskRunDeliveryOptions) -> Result<TaskRunOutcome, String> {
        options.chat.set("chat-1");
        self.chat_ready.add_permits(1);
        let mut cancel = options.cancel.expect("a run can be cancelled");
        cancel.wait_for(|cancelled| *cancelled).await.expect("the run's cancellation");
        drop(self.stopped.acquire().await);
        self.lines.lock().unwrap().push("Scheduled task was cancelled.");
        Err("Scheduled task was cancelled.".to_owned())
    }
}

/// rust-only: a run cancelled by hand names its chat, and the chat says so once its turn has stopped
/// (main/services/schedule-execution.ts:567-572, 955, 982), without the run waiting for it
#[tokio::test]
async fn a_cancelled_run_names_its_chat_and_the_chat_says_it_was_cancelled() {
    let chat = SlowToStopChat {
        chat_ready: Arc::new(tokio::sync::Semaphore::new(0)),
        stopped: Arc::new(tokio::sync::Semaphore::new(0)),
        lines: Arc::default(),
    };
    let (chat_ready, stopped, lines) =
        (Arc::clone(&chat.chat_ready), Arc::clone(&chat.stopped), Arc::clone(&chat.lines));
    let (_, sink, _) = execution(ScriptOutcome::Success, None);
    let runner = Arc::new(ScheduledTaskExecution::new(Arc::new(chat), sink, Arc::new(|| "run-1".to_owned())));
    let task = script_task(false);
    let run = {
        let (runner, task) = (Arc::clone(&runner), task.clone());
        tokio::spawn(async move { runner.run(task, ScheduledExecutionOptions::default()).await })
    };
    drop(chat_ready.acquire().await);
    assert_eq!(runner.cancel_all(), [task.id]);
    let run = run.await.unwrap().unwrap();
    assert_eq!(run.result, ScheduledRunResult::Blocked);
    assert_eq!(run.chat_id.as_deref(), Some("chat-1"));
    assert_eq!(run.cancelled, Some(true));
    assert!(lines.lock().unwrap().is_empty(), "the run did not wait for the chat");
    stopped.add_permits(1);
    while lines.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    assert_eq!(*lines.lock().unwrap(), ["Scheduled task was cancelled."]);
}
