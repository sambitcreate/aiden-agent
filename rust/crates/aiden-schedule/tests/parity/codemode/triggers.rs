//! Main v0.74, main/services/mcp-push-events.test.ts (codemode watches and MCP events through the
//! trigger runtime and its store)
//!
//! port-of: main/services/mcp-push-events.test.ts

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_schedule::codemode::ScheduledCodemodeOutcome;
use aiden_schedule::codemode_triggers::{CodemodeCheckRequest, TaskCompletion};
use aiden_schedule::mcp_events::{McpEventSubscribe, McpEventSubscription};
use aiden_schedule::mcp_push::{SubscribeMcpPushEventOptions, subscribe_mcp_push_event};
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::trigger_book::CodemodeStateCommit;
use aiden_schedule::triggers_runtime::{
    ResolvedWatchScript, ScheduledTaskTriggers, TriggerEvent, TriggerRuntimeDeps, WatchCheckOutcome, WatchFetchOutcome,
};
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::mcp_push_events::FakeMcpClient;

const NOW: u64 = 1_800_000_000_000;

type Check = Box<dyn Fn(&CodemodeCheckRequest) -> ScheduledCodemodeOutcome + Send + Sync>;
type RunAnswer = Result<(ScheduledRunResult, Option<&'static str>), String>;

type Timer = Box<dyn FnOnce() + Send>;

struct Deps {
    clock: AtomicU64,
    tasks: Mutex<Vec<ScheduledTask>>,
    check: Check,
    seen: Mutex<Vec<(String, Option<Value>, u64)>>,
    answers: Mutex<VecDeque<RunAnswer>>,
    delivered: Mutex<Vec<(String, TriggerEvent, String)>>,
    completed: Mutex<Vec<(String, TaskCompletion)>>,
    /// A person's save that lands just before the task would be turned off.
    edit_before_completion: Mutex<Option<fn(&mut ScheduledTask)>>,
    paused: Mutex<Vec<(String, String, bool)>>,
    errors: Mutex<Vec<String>>,
    clients: Vec<(&'static str, Arc<FakeMcpClient>)>,
    cursors: Mutex<Vec<(String, Option<String>)>>,
    timers: Mutex<Vec<(u64, Timer)>>,
}

impl Deps {
    fn change(&self, task_id: &str, change: impl FnOnce(&mut ScheduledTask)) {
        let mut tasks = self.tasks.lock().unwrap();
        let task = tasks.iter_mut().find(|task| task.id == task_id).unwrap();
        change(task);
        task.updated_at += 1;
    }

    fn deliveries(&self) -> usize {
        self.delivered.lock().unwrap().len()
    }
}

#[async_trait]
impl TriggerRuntimeDeps for Deps {
    async fn list_tasks(&self) -> Vec<ScheduledTask> {
        self.tasks.lock().unwrap().clone()
    }
    async fn pause_task(&self, task_id: &str, reason: &str) -> Result<(), String> {
        self.change(task_id, |task| {
            task.enabled = false;
            task.last_error = Some(reason.to_owned());
        });
        Ok(())
    }
    async fn notify_paused(&self, task: &ScheduledTask, error: &str, after_failures: bool) {
        self.paused.lock().unwrap().push((task.id.clone(), error.to_owned(), after_failures));
    }
    async fn run_event(&self, task_id: &str, event: TriggerEvent, run_id: &str) -> Result<ScheduledRun, String> {
        self.delivered.lock().unwrap().push((task_id.to_owned(), event, run_id.to_owned()));
        let answer = self.answers.lock().unwrap().pop_front().unwrap_or(Ok((ScheduledRunResult::Success, None)));
        let (result, reason) = answer?;
        Ok(ScheduledRun {
            id: run_id.to_owned(),
            task_id: task_id.to_owned(),
            started_at: 0,
            finished_at: 0,
            result,
            output: String::new(),
            error: None,
            chat_id: None,
            cancelled: None,
            skip_reason: reason.map(str::to_owned),
            by_hand: None,
        })
    }
    async fn fetch_url(&self, _url: &str, _public_only: bool) -> WatchFetchOutcome {
        WatchFetchOutcome::Err("unused".into())
    }
    async fn resolve_script(&self, _task: &ScheduledTask, _script: &str) -> Result<ResolvedWatchScript, String> {
        Err("unused".into())
    }
    async fn check_state_dir(&self) -> PathBuf {
        std::env::temp_dir()
    }
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn time_zone(&self) -> String {
        "UTC".into()
    }
    fn on_error(&self, message: &str) {
        self.errors.lock().unwrap().push(message.to_owned());
    }
    async fn run_codemode(&self, check: CodemodeCheckRequest) -> ScheduledCodemodeOutcome {
        self.seen.lock().unwrap().push((check.task.id.clone(), check.state.clone(), check.runs));
        (self.check)(&check)
    }
    async fn complete_task(&self, task_id: &str, reason: TaskCompletion, updated_at: i64) -> Result<bool, String> {
        if let Some(edit) = self.edit_before_completion.lock().unwrap().take() {
            self.change(task_id, edit);
        }
        if self.tasks.lock().unwrap().iter().any(|task| task.id == task_id && task.updated_at != updated_at) {
            return Ok(false);
        }
        self.completed.lock().unwrap().push((task_id.to_owned(), reason));
        self.change(task_id, |task| task.enabled = false);
        Ok(true)
    }
    async fn subscribe_mcp_event(
        &self,
        subscribe: McpEventSubscribe,
    ) -> Result<Option<Arc<dyn McpEventSubscription>>, String> {
        self.cursors.lock().unwrap().push((subscribe.task.id.clone(), subscribe.cursor.clone()));
        let server = subscribe.event.server_id.clone();
        let Some((_, client)) = self.clients.iter().find(|(id, _)| *id == server) else { return Ok(None) };
        if !client.connected.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let subscription = subscribe_mcp_push_event(SubscribeMcpPushEventOptions {
            task_id: subscribe.task.id,
            trigger: subscribe.event,
            client: Arc::clone(client) as _,
            cursor: subscribe.cursor,
            on_event: subscribe.on_event,
            on_closed: subscribe.on_closed,
            now: Arc::new(|| NOW as i64),
        })
        .await?;
        Ok(Some(Arc::new(subscription)))
    }
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) {
        self.timers.lock().unwrap().push((self.now_ms() + ms, run));
    }
}

struct Harness {
    deps: Arc<Deps>,
    triggers: ScheduledTaskTriggers,
}

impl Harness {
    fn new(
        tasks: Vec<ScheduledTask>,
        clients: Vec<(&'static str, Arc<FakeMcpClient>)>,
        check: impl Fn(&CodemodeCheckRequest) -> ScheduledCodemodeOutcome + Send + Sync + 'static,
    ) -> Self {
        let deps = Arc::new(Deps {
            clock: AtomicU64::new(NOW),
            tasks: Mutex::new(tasks),
            check: Box::new(check),
            seen: Mutex::default(),
            answers: Mutex::default(),
            delivered: Mutex::default(),
            completed: Mutex::default(),
            edit_before_completion: Mutex::default(),
            paused: Mutex::default(),
            errors: Mutex::default(),
            clients,
            cursors: Mutex::default(),
            timers: Mutex::default(),
        });
        let triggers = ScheduledTaskTriggers::new(Arc::clone(&deps) as Arc<dyn TriggerRuntimeDeps>);
        Self { deps, triggers }
    }

    fn advance(&self, ms: u64) {
        self.deps.clock.fetch_add(ms, Ordering::SeqCst);
    }

    /// Fires what is due, as many times as firing arms something that is due too.
    async fn fire_timers(&self) {
        for _ in 0..10 {
            let now = self.deps.now_ms();
            let due: Vec<Box<dyn FnOnce() + Send>> = {
                let mut timers = self.deps.timers.lock().unwrap();
                let (due, later) = std::mem::take(&mut *timers).into_iter().partition(|(at, _)| *at <= now);
                *timers = later;
                let due: Vec<(u64, Box<dyn FnOnce() + Send>)> = due;
                due.into_iter().map(|(_, run)| run).collect()
            };
            if due.is_empty() {
                return;
            }
            due.into_iter().for_each(|run| run());
            self.triggers.idle().await;
        }
    }

    async fn state(&self, task_id: &str) -> (Option<Value>, u64, Option<String>) {
        let state = self.triggers.store().codemode_state(task_id).await.unwrap();
        (state.state, state.runs, state.event_cursor.flatten())
    }
}

fn task(id: &str, trigger: ScheduledTaskTrigger) -> ScheduledTask {
    ScheduledTask {
        id: id.into(),
        name: "Codemode task".into(),
        enabled: true,
        timezone: "UTC".into(),
        prompt: Some("Report findings.".into()),
        created_at: 1,
        updated_at: 1,
        trigger: Some(trigger),
        ..ScheduledTask::default()
    }
}

fn codemode(every_seconds: Option<u32>) -> ScheduledTaskTrigger {
    ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Codemode { code: "check()".into(), args: None },
        every_minutes: 1,
        every_seconds,
        agent_proposed: None,
    }
}

fn mcp_event(server_id: &str, event: &str, code: Option<&str>) -> ScheduledTaskTrigger {
    ScheduledTaskTrigger::McpEvent {
        server_id: server_id.into(),
        event: event.into(),
        resource_uri: None,
        args: None,
        code: code.map(str::to_owned),
    }
}

fn checked(wake: Option<&str>, state: Option<Value>, done: bool) -> ScheduledCodemodeOutcome {
    ScheduledCodemodeOutcome::Ok {
        woke: wake.is_some(),
        wake_prompt: wake.map(str::to_owned),
        wake_summary: None,
        has_state: state.is_some(),
        state,
        done,
        logs: vec!["log".into()],
        tool_calls: Vec::new(),
        duration_ms: 1,
    }
}

/// ts: codemode watch supports sub-minute cadence, 0-token quiet commit, transactional wake/done rollback, unavailable skip, 3-failure auto-pause, and expiresAt
#[tokio::test]
async fn a_codemode_watch_commits_its_state_only_after_its_wake_was_delivered() {
    let outcomes = Mutex::new(VecDeque::from([
        checked(None, Some(json!({ "step": 1 })), false),
        checked(Some("Alert step 2"), Some(json!({ "step": 2 })), true),
        ScheduledCodemodeOutcome::unavailable("QuickJS busy"),
        checked(Some("Alert step 2 retry"), Some(json!({ "step": 2 })), true),
    ]));
    let mut watch = task("cm", codemode(Some(15)));
    watch.expires_at = Some(NOW as i64 + 300_000);
    let h = Harness::new(vec![watch], vec![], move |_| outcomes.lock().unwrap().pop_front().unwrap());
    h.deps.answers.lock().unwrap().push_back(Ok((ScheduledRunResult::Skipped, Some("chat_busy"))));

    h.triggers.start().await;
    h.fire_timers().await;
    assert_eq!(h.deps.deliveries(), 0, "a quiet check runs no model");
    assert_eq!(h.state("cm").await, (Some(json!({ "step": 1 })), 1, None));

    h.advance(14_000);
    h.fire_timers().await;
    assert_eq!(h.deps.seen.lock().unwrap().len(), 1, "nothing fires before 15 seconds");
    h.advance(1_000);
    h.fire_timers().await;
    // Its chat was busy: the state stays and the task is not done.
    assert_eq!(h.deps.deliveries(), 1);
    assert_eq!(h.state("cm").await, (Some(json!({ "step": 1 })), 1, None));
    assert!(h.deps.completed.lock().unwrap().is_empty());

    h.advance(15_000);
    h.fire_timers().await;
    assert_eq!(h.triggers.routine("cm").await.unwrap().watch.unwrap().failures, 0, "unavailable is no failure");
    assert!(h.deps.paused.lock().unwrap().is_empty());

    h.advance(15_000);
    h.fire_timers().await;
    let states: Vec<Option<Value>> = h.deps.seen.lock().unwrap().iter().map(|(_, state, _)| state.clone()).collect();
    let step = Some(json!({ "step": 1 }));
    assert_eq!(states, [None, step.clone(), step.clone(), step]);
    assert_eq!(h.state("cm").await, (Some(json!({ "step": 2 })), 2, None));
    assert_eq!(*h.deps.completed.lock().unwrap(), [("cm".to_owned(), TaskCompletion::Done)]);
    {
        let delivered = h.deps.delivered.lock().unwrap();
        let (_, event, run_id) = &delivered[1];
        assert_eq!((event.source.as_str(), event.payload.as_str()), ("watch", "Alert step 2 retry"));
        assert_eq!(*run_id, format!("event:cm:{}", event.event_id));
        assert_ne!(event.event_id, delivered[0].1.event_id);
    }

    // Finished: no further check is armed.
    h.advance(60_000);
    h.fire_timers().await;
    assert_eq!(h.deps.seen.lock().unwrap().len(), 4);
    assert!(h.deps.errors.lock().unwrap().is_empty());
}

/// ts: codemode watch auto-pauses after 3 consecutive failures and stops on expiresAt
#[tokio::test]
async fn a_codemode_watch_pauses_after_three_failures_and_ends_at_its_deadline() {
    let mut expiring = task("cm-expire", codemode(None));
    expiring.expires_at = Some(NOW as i64 + 30_000);
    let h = Harness::new(vec![task("cm-fail", codemode(None)), expiring], vec![], |check| {
        assert_eq!(check.task.id, "cm-fail");
        ScheduledCodemodeOutcome::Err {
            error: "SyntaxError in check".into(),
            unavailable: false,
            logs: vec!["err".into()],
            tool_calls: Vec::new(),
            duration_ms: 2,
        }
    });
    h.triggers.start().await;
    for expected in [WatchCheckOutcome::Error, WatchCheckOutcome::Error, WatchCheckOutcome::Paused] {
        assert_eq!(h.triggers.check_now("cm-fail").await, expected);
        h.advance(60_000);
    }
    assert_eq!(*h.deps.paused.lock().unwrap(), [("cm-fail".to_owned(), "SyntaxError in check".to_owned(), true)]);
    assert!(!h.deps.tasks.lock().unwrap()[0].enabled);
    assert_eq!(h.triggers.store().codemode_state("cm-fail").await.unwrap().last_logs.as_deref(), Some("err"));

    assert_eq!(h.triggers.check_now("cm-expire").await, WatchCheckOutcome::Skipped);
    assert_eq!(*h.deps.completed.lock().unwrap(), [("cm-expire".to_owned(), TaskCompletion::Expired)]);
}

/// ts: codemode wakes enforce per-task 5-minute minGapMs and MCP notification bursts are bounded
#[tokio::test]
async fn codemode_wakes_keep_the_five_minute_gap() {
    let h = Harness::new(vec![task("cm-gap", codemode(None))], vec![], |_| {
        checked(Some("Urgent ping"), Some(json!({ "count": 1 })), false)
    });
    h.triggers.start().await;
    assert_eq!(h.triggers.check_now("cm-gap").await, WatchCheckOutcome::Changed);
    h.advance(15_000);
    assert_eq!(h.triggers.check_now("cm-gap").await, WatchCheckOutcome::Error);
    assert_eq!(h.deps.deliveries(), 1);
    h.advance(5 * 60_000);
    assert_eq!(h.triggers.check_now("cm-gap").await, WatchCheckOutcome::Changed);
    assert_eq!(h.deps.deliveries(), 2);
}

/// A changed or paused task drops what its check found (`rearmCodemodeWatchesOnce` aborts it, and
/// `commitCodemodeState` compares the revision).
#[tokio::test]
async fn a_task_changed_while_it_is_checked_keeps_neither_state_nor_wake() {
    let deps: Arc<Mutex<Option<Arc<Deps>>>> = Arc::default();
    let shared = Arc::clone(&deps);
    let h = Harness::new(vec![task("cm", codemode(None))], vec![], move |_| {
        let deps = shared.lock().unwrap().clone().unwrap();
        deps.change("cm", |task| task.prompt = Some("Something else.".into()));
        checked(Some("Old news"), Some(json!({ "old": true })), true)
    });
    *deps.lock().unwrap() = Some(Arc::clone(&h.deps));
    h.triggers.start().await;
    assert_eq!(h.triggers.check_now("cm").await, WatchCheckOutcome::Skipped);
    assert_eq!(h.deps.deliveries(), 0);
    assert_eq!(h.state("cm").await.0, None);
    assert!(h.deps.completed.lock().unwrap().is_empty());
    *deps.lock().unwrap() = None;
}

/// A check that ended the task must not turn off what the person saved at that moment. main does
/// (`completeTask` gets no `updatedAt`, `main/services/scheduled-task-triggers-main.ts:130`).
#[tokio::test]
async fn a_finished_check_leaves_a_task_edited_at_the_same_moment_on() {
    let client = event_client();
    let filtered = task("mcp", mcp_event("srv", "alert.fired", Some("filter()")));
    let h = Harness::new(vec![task("cm", codemode(None)), filtered], vec![("srv", Arc::clone(&client))], |_| {
        checked(None, None, true)
    });
    h.triggers.start().await;
    let on = |h: &Harness, id: &str| h.deps.tasks.lock().unwrap().iter().any(|task| task.id == id && task.enabled);

    // The edit is one the trigger book does not see as a new trigger.
    *h.deps.edit_before_completion.lock().unwrap() = Some(|task| task.model = Some("another".into()));
    h.advance(60_000);
    h.fire_timers().await;
    assert!(on(&h, "cm"));
    // It is still watched: the next check, on the task as it is now, ends it.
    h.advance(60_000);
    h.fire_timers().await;
    assert!(!on(&h, "cm"));

    *h.deps.edit_before_completion.lock().unwrap() = Some(|task| task.name = "Renamed".into());
    client.notify("alert.fired", json!({ "id": "one" }));
    h.triggers.idle().await;
    assert!(on(&h, "mcp"));
    assert_ne!(client.listeners(), (0, 0), "it keeps listening");
    client.notify("alert.fired", json!({ "id": "two" }));
    h.triggers.idle().await;
    assert!(!on(&h, "mcp"));
    assert_eq!(client.listeners(), (0, 0));
}

/// The same while the check runs: "done" was about the old end date.
#[tokio::test]
async fn a_task_given_a_new_end_while_it_is_checked_is_not_done() {
    let deps: Arc<Mutex<Option<Arc<Deps>>>> = Arc::default();
    let shared = Arc::clone(&deps);
    let h = Harness::new(vec![task("cm", codemode(None))], vec![], move |_| {
        if let Some(deps) = shared.lock().unwrap().take() {
            deps.change("cm", |task| task.expires_at = Some(NOW as i64 + 3_600_000));
        }
        checked(None, None, true)
    });
    *deps.lock().unwrap() = Some(Arc::clone(&h.deps));
    h.triggers.start().await;
    assert_eq!(h.triggers.check_now("cm").await, WatchCheckOutcome::NoChange);
    assert!(h.deps.completed.lock().unwrap().is_empty());
    assert_eq!(h.triggers.check_now("cm").await, WatchCheckOutcome::NoChange);
    assert_eq!(h.deps.completed.lock().unwrap().len(), 1);
}

fn event_client() -> Arc<FakeMcpClient> {
    let client = FakeMcpClient::new(json!({}));
    client.answers("events/subscribe", |_| Ok(json!({ "subscriptionId": "sub" })));
    client.answers("events/unsubscribe", |_| Ok(json!({})));
    client
}

/// ts: mcp_event reconciles subscriptions with persisted cursor, supports 0-token filter and transactional direct delivery
#[tokio::test]
async fn mcp_events_resume_from_their_cursor_and_move_it_only_after_delivery() {
    let (filtered, direct) = (event_client(), event_client());
    let h = Harness::new(
        vec![
            task("mcp-filtered", mcp_event("srv-filtered", "deploy.event", Some("filter()"))),
            task("mcp-direct", mcp_event("srv-direct", "alert.fired", None)),
        ],
        vec![("srv-filtered", Arc::clone(&filtered)), ("srv-direct", Arc::clone(&direct))],
        |check| {
            let event = check.event.as_ref().unwrap();
            if event.data["urgent"] == json!(true) {
                checked(Some("Urgent deploy failure!"), Some(json!({ "lastUrgentId": event.id })), false)
            } else {
                checked(None, Some(json!({ "lastQuietId": event.id })), false)
            }
        },
    );
    let seed = CodemodeStateCommit { event_cursor: Some(Some("cur-0".into())), ..CodemodeStateCommit::default() };
    assert!(h.triggers.store().commit_codemode_state("mcp-filtered", seed).await.unwrap());

    h.triggers.start().await;
    assert_eq!(
        *h.deps.cursors.lock().unwrap(),
        [("mcp-filtered".to_owned(), Some("cur-0".to_owned())), ("mcp-direct".to_owned(), None)]
    );

    filtered.notify("deploy.event", json!({ "id": "e-1", "cursor": "cur-1", "urgent": false }));
    h.triggers.idle().await;
    assert_eq!(h.deps.deliveries(), 0);
    assert_eq!(h.state("mcp-filtered").await, (Some(json!({ "lastQuietId": "e-1" })), 1, Some("cur-1".into())));

    filtered.notify("deploy.event", json!({ "id": "e-2", "cursor": "cur-2", "urgent": true }));
    h.triggers.idle().await;
    assert_eq!(h.deps.delivered.lock().unwrap()[0].1.payload, "Urgent deploy failure!");
    assert_eq!(h.state("mcp-filtered").await, (Some(json!({ "lastUrgentId": "e-2" })), 2, Some("cur-2".into())));

    h.deps.answers.lock().unwrap().push_back(Err("Transient delivery error".into()));
    direct.notify("alert.fired", json!({ "id": "d-1", "cursor": "d-cur-1", "msg": "Disk 95%" }));
    h.triggers.idle().await;
    assert_eq!(h.state("mcp-direct").await.2, None, "an undelivered event is asked for again");
    direct.notify("alert.fired", json!({ "id": "d-2", "cursor": "d-cur-2", "msg": "Disk 99%" }));
    h.triggers.idle().await;
    assert_eq!(h.state("mcp-direct").await.2.as_deref(), Some("d-cur-2"));
    let payload = h.deps.delivered.lock().unwrap().last().unwrap().1.payload.clone();
    assert!(payload.starts_with("MCP push event: alert.fired\nServer: srv-direct\n\n{"), "{payload}");
    assert!(payload.contains("Disk 99%"));

    h.triggers.stop();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!((filtered.listeners(), direct.listeners()), ((0, 0), (0, 0)));
}

/// `onClosed` drops the stream; the next re-arm on a connected server opens it again, and a paused
/// task's stream ends (`reconcileMcpEventSubscriptionsOnce`).
#[tokio::test]
async fn an_mcp_event_stream_is_opened_again_after_a_reconnect_and_closed_with_its_task() {
    let client = event_client();
    let h = Harness::new(
        vec![task("mcp", mcp_event("srv", "alert.fired", None))],
        vec![("srv", Arc::clone(&client))],
        |_| panic!("no filter"),
    );
    h.triggers.start().await;
    h.triggers.rearm().await;
    assert_eq!(h.deps.cursors.lock().unwrap().len(), 1, "one stream per task");

    client.close();
    h.triggers.rearm().await;
    client.connected.store(true, Ordering::SeqCst);
    h.triggers.rearm().await;
    client.notify("alert.fired", json!({ "id": "a-1", "cursor": "c-1" }));
    h.triggers.idle().await;
    assert_eq!(h.deps.deliveries(), 1);

    h.deps.change("mcp", |task| task.enabled = false);
    h.triggers.rearm().await;
    assert_eq!(client.listeners(), (0, 0));
    client.notify("alert.fired", json!({ "id": "a-2" }));
    h.triggers.idle().await;
    assert_eq!(h.deps.deliveries(), 1);
}

/// `armMcpExpiryTimer`: a waiting event task ends at its deadline without an event.
#[tokio::test]
async fn an_mcp_event_task_ends_at_its_deadline() {
    let client = event_client();
    let mut waiting = task("mcp", mcp_event("srv", "alert.fired", None));
    waiting.expires_at = Some(NOW as i64 + 45_000);
    let h = Harness::new(vec![waiting], vec![("srv", Arc::clone(&client))], |_| panic!("no filter"));
    h.triggers.start().await;
    for (wait, over) in [(30_000, 0), (14_000, 0), (1_000, 1)] {
        h.advance(wait);
        h.fire_timers().await;
        assert_eq!(h.deps.completed.lock().unwrap().len(), over);
    }
    assert_eq!(*h.deps.completed.lock().unwrap(), [("mcp".to_owned(), TaskCompletion::Expired)]);
    assert_eq!(client.listeners(), (0, 0));
}

/// The stream stays open when only the end changes, so its timer must follow the new end.
#[tokio::test]
async fn an_mcp_event_task_given_a_later_end_keeps_listening_until_then() {
    let client = event_client();
    let mut waiting = task("mcp", mcp_event("srv", "alert.fired", None));
    waiting.expires_at = Some(NOW as i64 + 45_000);
    let h = Harness::new(vec![waiting], vec![("srv", Arc::clone(&client))], |_| panic!("no filter"));
    h.triggers.start().await;
    h.deps.change("mcp", |task| task.expires_at = Some(NOW as i64 + 100_000));
    for (wait, over) in [(30_000, 0), (15_000, 0), (30_000, 0), (24_000, 0), (1_000, 1)] {
        h.advance(wait);
        h.fire_timers().await;
        assert_eq!(h.deps.completed.lock().unwrap().len(), over);
    }
}

/// `enqueueMcpEvent`: at most 8 wait, and a newer notice about one resource replaces the older one.
#[tokio::test]
async fn a_burst_of_mcp_events_is_bounded() {
    let client = event_client();
    let h = Harness::new(
        vec![task("mcp", mcp_event("srv", "alert.fired", Some("filter()")))],
        vec![("srv", Arc::clone(&client))],
        |check| checked(None, Some(json!(check.event.as_ref().unwrap().id)), false),
    );
    h.triggers.start().await;
    for n in 0..20 {
        client.notify("alert.fired", json!({ "id": format!("n-{n}") }));
    }
    for n in 0..5 {
        client.notify("alert.fired", json!({ "id": format!("r-{n}"), "uri": "file:///same" }));
    }
    h.triggers.idle().await;
    let (state, runs, _) = h.state("mcp").await;
    assert_eq!((state, runs), (Some(json!("r-4")), 8));
}

/// v0.75.0 `MCP_SUBSCRIPTION_RECONCILE_CONCURRENCY` (scheduled-task-triggers.ts), which main does not test:
/// seven servers that take 100 ms each: streams that end are ended before the new ones open, four at a
/// time, and a stop asks nothing more.
#[tokio::test(start_paused = true)]
async fn slow_servers_are_subscribed_together_after_the_old_streams_end() {
    const SERVERS: [&str; 7] = ["s0", "s1", "s2", "s3", "s4", "s5", "s6"];
    let clients: Vec<_> = SERVERS.iter().map(|id| (*id, event_client())).collect();
    let tasks = SERVERS.iter().map(|id| task(id, mcp_event(id, "one", None))).collect();
    let h = Harness::new(tasks, clients.clone(), |_| panic!("no filter"));
    h.deps.tasks.lock().unwrap()[2..].iter_mut().for_each(|task| task.enabled = false);
    h.triggers.start().await;
    let asked = || h.deps.cursors.lock().unwrap().iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    assert_eq!(asked(), ["s0", "s1"]);

    clients.iter().for_each(|(_, client)| *client.takes.lock().unwrap() = Duration::from_millis(100));
    for id in SERVERS {
        h.deps.change(id, |task| task.enabled = !task.enabled);
    }
    let began = tokio::time::Instant::now();
    h.triggers.rearm().await;
    assert_eq!(asked(), SERVERS, "in the order of the tasks");
    assert_eq!(began.elapsed().as_millis(), 300, "one round of old streams, then five new ones in two rounds");
    let open: Vec<_> = clients.iter().map(|(_, client)| client.listeners() != (0, 0)).collect();
    assert_eq!(open, [false, false, true, true, true, true, true]);

    // Stopped while four servers are asked: the other three are left alone.
    for id in SERVERS {
        h.deps.change(id, |task| {
            task.enabled = true;
            task.trigger = Some(mcp_event(id, "two", None));
        });
    }
    let count = asked().len();
    tokio::join!(h.triggers.rearm(), async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(asked().len(), count + 4);
        h.triggers.stop();
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(asked().len(), count + 4, "a stop asks no further server");
    assert!(clients.iter().all(|(_, client)| client.listeners() == (0, 0)), "and leaves no stream open");
}
