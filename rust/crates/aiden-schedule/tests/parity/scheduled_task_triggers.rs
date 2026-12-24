//! port-of: main/services/scheduled-task-triggers.test.ts
//!
//! Covers URL/script watches, agent-proposed public-only checks, baseline/diff/3-failure
//! pause, capped 8 KiB script state, bound script replacement pause, 4-concurrent-run cap,
//! the persisted trigger book (`scheduled-task-triggers.json`: fingerprint/revision, held
//! events, running receipts, the 5-minute gap and 48-a-day limits across restarts), and the
//! connected-app trigger module (Find sources, save/bind, drift and revocation).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_schedule::codemode_triggers::TaskCompletion;
use aiden_schedule::connector_trigger::{
    BotConnectorWatchError, ConnectorDiscovery, ConnectorRead, ConnectorSaveHost, ConnectorWatchBaseline,
    ConnectorWatchBinding, ConnectorWatchConnection, ConnectorWatchItem, ConnectorWatchToolAuthority,
    TaskConnectorPorts, TaskConnectorSource, TaskConnectorTriggers, connector_trigger_for_save, save_connector_task,
};
use aiden_schedule::link_listener::LinkListener;
use aiden_schedule::link_trigger::LinkAdmission;
use aiden_schedule::script::{ScriptLookupInput, assert_scheduled_script_binding, bind_scheduled_script};
use aiden_schedule::tool::{ToolMcpServer, ToolMcpServerDetails};
use aiden_schedule::trigger::{
    ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels, ScheduledTaskLinkFilter, ScheduledTaskTrigger,
    ScheduledTaskWatchSource,
};
use aiden_schedule::trigger_book::{
    AppendLogOptions, EventReceipt, MemoryTriggerBookPersistence, Mutation, ScheduledTaskTriggerStore,
    TaskLinkLogEntry, TriggerBookPersistence, TriggerBookTasks,
};
use aiden_schedule::triggers_runtime::{
    MAX_CONCURRENT_TRIGGER_RUNS, ResolvedWatchScript, ScheduledTaskTriggers, TriggerEvent, TriggerRuntimeDeps,
    UNKNOWN_LINK_CALLS_PER_MINUTE, WATCH_STATE_MAX_BYTES, WatchCheckOutcome, WatchFetchOutcome, hash_task_link_token,
    verify_webhook_hmac_sha256, webhook_matches_filters,
};
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission,
};
use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

fn watch_task(id: &str, trigger: ScheduledTaskTrigger) -> ScheduledTask {
    ScheduledTask {
        id: id.into(),
        name: "Status page".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: String::new(),
        timezone: "UTC".into(),
        prompt: Some("Tell me what changed.".into()),
        permission: ScheduledTaskPermission::ReadOnly,
        notify: true,
        trigger: Some(trigger),
        created_at: 1,
        updated_at: 1,
        ..ScheduledTask::default()
    }
}

/// What one run does in turn: records a result, or fails before anything is recorded.
enum MockRun {
    Success,
    Skipped(&'static str),
    Fails(String),
}

struct MockTriggerDeps {
    clock: AtomicU64,
    tasks: Mutex<Vec<ScheduledTask>>,
    checks: Mutex<VecDeque<WatchFetchOutcome>>,
    fetched: Mutex<Vec<(String, bool)>>,
    events: Mutex<Vec<(String, TriggerEvent, String)>>,
    cards: Mutex<Vec<(String, String, bool)>>,
    drops: Mutex<Vec<(String, String, String)>>,
    runs: Mutex<HashMap<String, ScheduledRun>>,
    run_script: Mutex<VecDeque<MockRun>>,
    released: Mutex<Vec<String>>,
    needs_source: Mutex<Vec<String>>,
    connectors: Mutex<Option<Arc<TaskConnectorTriggers>>>,
    state_dir: PathBuf,
    workspace_dir: Option<PathBuf>,
    script_dir: PathBuf,
    use_bound_script: bool,
    running: AtomicUsize,
    peak: AtomicUsize,
    gates: Mutex<Vec<oneshot::Receiver<()>>>,
    timers: Mutex<Vec<PendingTimer>>,
}

/// A scheduled callback and its delay in ms.
type PendingTimer = (Box<dyn FnOnce() + Send>, u64);

impl MockTriggerDeps {
    fn new(tasks: Vec<ScheduledTask>, checks: Vec<WatchFetchOutcome>, dir: PathBuf) -> Self {
        Self {
            clock: AtomicU64::new(1_800_000_000_000),
            tasks: Mutex::new(tasks),
            checks: Mutex::new(checks.into()),
            fetched: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            cards: Mutex::new(Vec::new()),
            drops: Mutex::new(Vec::new()),
            runs: Mutex::new(HashMap::new()),
            run_script: Mutex::new(VecDeque::new()),
            released: Mutex::new(Vec::new()),
            needs_source: Mutex::new(Vec::new()),
            connectors: Mutex::new(None),
            state_dir: dir.join("state"),
            workspace_dir: None,
            script_dir: dir,
            use_bound_script: false,
            running: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            gates: Mutex::new(Vec::new()),
            timers: Mutex::new(Vec::new()),
        }
    }

    fn set_trigger(&self, index: usize, trigger: ScheduledTaskTrigger) {
        self.tasks.lock().unwrap()[index].trigger = Some(trigger);
    }

    fn task(&self, index: usize) -> ScheduledTask {
        self.tasks.lock().unwrap()[index].clone()
    }
}

#[async_trait]
impl TriggerRuntimeDeps for MockTriggerDeps {
    async fn list_tasks(&self) -> Vec<ScheduledTask> {
        self.tasks.lock().unwrap().clone()
    }
    async fn pause_task(&self, task_id: &str, reason: &str) -> Result<(), String> {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(t) = tasks.iter_mut().find(|t| t.id == task_id) {
            t.enabled = false;
            t.last_error = Some(reason.to_string());
            t.updated_at += 1;
        }
        Ok(())
    }
    async fn complete_task(&self, _task_id: &str, _reason: TaskCompletion) -> Result<(), String> {
        Err("unused".into())
    }
    async fn notify_paused(&self, task: &ScheduledTask, error: &str, after_failures: bool) {
        self.cards.lock().unwrap().push((task.id.clone(), error.to_string(), after_failures));
    }
    async fn run_event(&self, task_id: &str, event: TriggerEvent, run_id: &str) -> Result<ScheduledRun, String> {
        let cur = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.peak.fetch_max(cur, Ordering::SeqCst);
        let gate = {
            let mut g = self.gates.lock().unwrap();
            if g.is_empty() { None } else { Some(g.remove(0)) }
        };
        if let Some(rx) = gate {
            let _ok = rx.await.is_ok();
        }
        self.events.lock().unwrap().push((task_id.to_string(), event, run_id.to_string()));
        self.running.fetch_sub(1, Ordering::SeqCst);
        let now = self.clock.load(Ordering::SeqCst) as i64;
        let outcome = self.run_script.lock().unwrap().pop_front().unwrap_or(MockRun::Success);
        let run = match outcome {
            MockRun::Fails(error) => return Err(error),
            MockRun::Skipped(reason) => ScheduledRun {
                id: run_id.to_string(),
                task_id: task_id.to_string(),
                started_at: now,
                finished_at: now,
                result: ScheduledRunResult::Skipped,
                output: String::new(),
                error: None,
                chat_id: None,
                cancelled: None,
                skip_reason: Some(reason.to_owned()),
                by_hand: None,
            },
            MockRun::Success => ScheduledRun {
                id: run_id.to_string(),
                task_id: task_id.to_string(),
                started_at: now,
                finished_at: now,
                result: ScheduledRunResult::Success,
                output: String::new(),
                error: None,
                chat_id: None,
                cancelled: None,
                skip_reason: None,
                by_hand: None,
            },
        };
        self.runs.lock().unwrap().insert(run_id.to_string(), run.clone());
        Ok(run)
    }
    async fn find_run(&self, _task_id: &str, run_id: &str) -> Option<ScheduledRun> {
        self.runs.lock().unwrap().get(run_id).cloned()
    }
    async fn fetch_url(&self, url: &str, public_only: bool) -> WatchFetchOutcome {
        self.fetched.lock().unwrap().push((url.to_string(), public_only));
        self.checks.lock().unwrap().pop_front().unwrap_or_else(|| WatchFetchOutcome::Err("No more checks.".into()))
    }
    async fn resolve_script(&self, task: &ScheduledTask, script: &str) -> Result<ResolvedWatchScript, String> {
        if self.use_bound_script {
            assert_scheduled_script_binding(
                task.script_binding.as_ref(),
                Some(self.workspace_dir.as_deref()),
                Some(script),
            )?;
            let binding = task.script_binding.clone().unwrap();
            return Ok(ResolvedWatchScript {
                path: PathBuf::from(&binding.file.path),
                cwd: self.workspace_dir.clone().unwrap_or_else(|| self.script_dir.clone()),
                binding: Some(binding),
            });
        }
        Ok(ResolvedWatchScript { path: self.script_dir.join(script), cwd: self.script_dir.clone(), binding: None })
    }
    async fn connector_check(
        &self,
        task: &ScheduledTask,
        source: Option<&TaskConnectorSource>,
        baseline: Option<&ConnectorWatchBaseline>,
    ) -> aiden_schedule::connector_trigger::ConnectorCheckOutcome {
        let connector = self.connectors.lock().unwrap().clone();
        let Some(connector) = connector else {
            return aiden_schedule::connector_trigger::ConnectorCheckOutcome::failed(
                "Connected-app checks aren't available here.",
            );
        };
        connector.check(task, source, baseline).await
    }
    fn released(&self, task_id: &str) {
        self.released.lock().unwrap().push(task_id.to_string());
    }
    async fn dropped(&self, task: &ScheduledTask, summary: &str, text: &str) -> Result<(), String> {
        self.drops.lock().unwrap().push((task.id.clone(), summary.to_owned(), text.to_owned()));
        Ok(())
    }
    async fn needs_source(&self, task_id: &str) {
        self.needs_source.lock().unwrap().push(task_id.to_string());
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(task) = tasks.iter_mut().find(|task| task.id == task_id)
            && task.last_error.as_deref() != Some(aiden_schedule::trigger::TASK_CONNECTOR_NEEDS_SOURCE)
        {
            task.last_error = Some(aiden_schedule::trigger::TASK_CONNECTOR_NEEDS_SOURCE.to_owned());
            task.updated_at += 1;
        }
    }
    async fn check_state_dir(&self) -> PathBuf {
        self.state_dir.clone()
    }
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn time_zone(&self) -> String {
        "UTC".to_owned()
    }
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) {
        self.timers.lock().unwrap().push((run, ms));
    }
}

/// Fires every armed timer, then lets the runs they spawned finish.
async fn fire_timers(deps: &MockTriggerDeps) {
    let timers: Vec<_> = deps.timers.lock().unwrap().drain(..).collect();
    for (run, _) in timers {
        run();
    }
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

struct MockBookTasks(Arc<MockTriggerDeps>);

#[async_trait]
impl TriggerBookTasks for MockBookTasks {
    async fn list(&self) -> Vec<ScheduledTask> {
        self.0.list_tasks().await
    }
    async fn pause(&self, task_id: &str, reason: &str, _after_failures: bool) -> Result<(), String> {
        self.0.pause_task(task_id, reason).await
    }
    fn released(&self, task_id: &str) {
        self.0.released(task_id);
    }
}

fn store_now(deps: &Arc<MockTriggerDeps>) -> Arc<dyn Fn() -> u64 + Send + Sync> {
    let deps = Arc::clone(deps);
    Arc::new(move || deps.clock.load(Ordering::SeqCst))
}

fn link_now(deps: &Arc<LinkDeps>) -> Arc<dyn Fn() -> u64 + Send + Sync> {
    let deps = Arc::clone(deps);
    Arc::new(move || deps.clock.load(Ordering::SeqCst))
}

/// A harness over an explicit in-memory book, so tests can seed and re-open it.
fn store_harness(
    tasks: Vec<ScheduledTask>,
    checks: Vec<WatchFetchOutcome>,
    dir: PathBuf,
) -> (Arc<MockTriggerDeps>, ScheduledTaskTriggers, Arc<MemoryTriggerBookPersistence>) {
    let deps = Arc::new(MockTriggerDeps::new(tasks, checks, dir));
    let persistence = Arc::new(MemoryTriggerBookPersistence::new(json!({ "version": 1, "tasks": {} })));
    let store = Arc::new(ScheduledTaskTriggerStore::new(
        persistence.clone(),
        Arc::new(MockBookTasks(Arc::clone(&deps))),
        store_now(&deps),
    ));
    let runtime: Arc<dyn TriggerRuntimeDeps> = deps.clone();
    let triggers = ScheduledTaskTriggers::with_store(runtime, store);
    (deps, triggers, persistence)
}

/// A second runtime over the same persisted book (`Aiden restarts`).
fn reopen(deps: &Arc<MockTriggerDeps>, persistence: &Arc<MemoryTriggerBookPersistence>) -> ScheduledTaskTriggers {
    let store = Arc::new(ScheduledTaskTriggerStore::new(
        persistence.clone(),
        Arc::new(MockBookTasks(Arc::clone(deps))),
        store_now(deps),
    ));
    let runtime: Arc<dyn TriggerRuntimeDeps> = deps.clone();
    ScheduledTaskTriggers::with_store(runtime, store)
}

/// The spec's `check()`: one check, then everything it started (`checkNow` then `idle`).
async fn check(triggers: &ScheduledTaskTriggers, task_id: &str) -> WatchCheckOutcome {
    let outcome = triggers.check_now(task_id).await;
    triggers.idle().await;
    outcome
}

fn watch_url_trigger(url: impl Into<String>, every_minutes: u32, agent_proposed: Option<bool>) -> ScheduledTaskTrigger {
    ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Url { url: url.into() },
        every_minutes,
        every_seconds: None,
        agent_proposed,
    }
}

/// ts: a watch Aiden proposed checks only public addresses; one the person set up checks as before
#[tokio::test]
async fn a_watch_aiden_proposed_checks_only_public_addresses() {
    let tmp = TempDir::new().unwrap();
    let t1 = watch_task("task-1", watch_url_trigger("https://example.com/status", 15, None));
    let t2 = watch_task("task-2", watch_url_trigger("https://status.example.com/", 15, Some(true)));
    let deps = Arc::new(MockTriggerDeps::new(
        vec![t1, t2],
        vec![WatchFetchOutcome::Ok(Vec::new()), WatchFetchOutcome::Ok(Vec::new())],
        tmp.path().to_path_buf(),
    ));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    check(&triggers, "task-1").await;
    check(&triggers, "task-2").await;
    let flags: Vec<bool> = deps.fetched.lock().unwrap().iter().map(|(_, p)| *p).collect();
    assert_eq!(flags, vec![false, true]);
}

/// rust-only: a watch Aiden proposed that names a private address pauses at once without a fetch.
#[tokio::test]
async fn an_agent_proposed_private_watch_pauses_without_fetching() {
    let tmp = TempDir::new().unwrap();
    let task = watch_task("task-3", watch_url_trigger("http://127.0.0.1:8080/internal", 15, Some(true)));
    let deps = Arc::new(MockTriggerDeps::new(vec![task], vec![], tmp.path().to_path_buf()));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    assert_eq!(check(&triggers, "task-3").await, WatchCheckOutcome::Paused);
    assert!(deps.fetched.lock().unwrap().is_empty());
    assert!(!deps.tasks.lock().unwrap()[0].enabled);
}

/// ts: a watched page that changes runs the task once with what changed
#[tokio::test]
async fn watched_page_that_changes_runs_task_once_with_before_and_after() {
    let tmp = TempDir::new().unwrap();
    let t = watch_task("task-1", watch_url_trigger("https://example.com/status", 15, None));
    let deps = Arc::new(MockTriggerDeps::new(
        vec![t],
        vec![
            WatchFetchOutcome::Ok(b"Status: all good".to_vec()),
            WatchFetchOutcome::Ok(b"Status: all good".to_vec()),
            WatchFetchOutcome::Ok(b"Status: degraded".to_vec()),
        ],
        tmp.path().to_path_buf(),
    ));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);
    assert!(deps.events.lock().unwrap().is_empty());
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::NoChange);
    assert!(deps.events.lock().unwrap().is_empty());
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);

    let events = deps.events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "task-1");
    assert_eq!(events[0].1.source, "watch");
    assert!(events[0].1.payload.contains("degraded"));
    assert!(events[0].1.payload.contains("all good"));
    assert_eq!(events[0].2, format!("event:task-1:{}", events[0].1.event_id));
}

/// ts: a script watch stays quiet on empty output, reports what it prints, and keeps a capped private state file
#[tokio::test]
async fn script_watch_stays_quiet_on_empty_output_and_caps_state_file_at_8kb() {
    let tmp = TempDir::new().unwrap();
    let script_path = tmp.path().join("check.sh");
    std::fs::write(
        &script_path,
        [
            "#!/bin/bash",
            "printf 'run-%s\\n' \"$AIDEN_CHECK_RUNS\" >> \"$AIDEN_CHECK_STATE\"",
            "head -c 9000 /dev/zero | tr '\\0' 'x' >> \"$AIDEN_CHECK_STATE\"",
            "if [ \"$AIDEN_CHECK_RUNS\" -ge 2 ]; then echo \"new build $AIDEN_CHECK_RUNS\"; fi",
        ]
        .join("\n"),
    )
    .unwrap();
    let mut t = watch_task(
        "task-1",
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Script { script: "check.sh".into() },
            every_minutes: 5,
            every_seconds: None,
            agent_proposed: None,
        },
    );
    t.permission = ScheduledTaskPermission::Full;
    let deps = Arc::new(MockTriggerDeps::new(vec![t], vec![], tmp.path().to_path_buf()));
    let triggers = ScheduledTaskTriggers::new(deps.clone());

    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::NoChange);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::NoChange);
    assert!(deps.events.lock().unwrap().is_empty());
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap()[0].1.payload, "new build 2");

    let state = std::fs::read_to_string(tmp.path().join("state/task-1.state")).unwrap();
    assert_eq!(state.len(), WATCH_STATE_MAX_BYTES);
    assert!(state.starts_with("run-0\n"));
}

/// ts: bound script watch survives a workspace basename shadow and pauses immediately on file replacement
#[tokio::test]
async fn bound_script_watch_survives_shadow_and_pauses_on_file_replacement() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("workspace");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(ws.join(".aiden/scripts")).unwrap();
    std::fs::create_dir_all(home.join(".aiden/scripts")).unwrap();
    let global_script = home.join(".aiden/scripts/check.sh");
    let shadow = ws.join(".aiden/scripts/check.sh");
    let marker = tmp.path().join("shadow-ran");
    std::fs::write(&global_script, "#!/bin/bash\necho from-global\n").unwrap();
    let binding = bind_scheduled_script(&ScriptLookupInput {
        script: "check.sh".into(),
        workspace_root: Some(ws.clone()),
        home_directory: Some(home.clone()),
    })
    .unwrap();
    assert_eq!(binding.location, "global");
    std::fs::write(&shadow, format!("#!/bin/bash\ntouch '{}'\necho from-shadow\n", marker.display())).unwrap();

    let mut t = watch_task(
        "task-1",
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Script { script: "check.sh".into() },
            every_minutes: 5,
            every_seconds: None,
            agent_proposed: None,
        },
    );
    t.permission = ScheduledTaskPermission::Full;
    t.workspace_id = Some("ws-1".into());
    t.script_binding = Some(binding);

    let mut mock = MockTriggerDeps::new(vec![t], vec![], tmp.path().to_path_buf());
    mock.workspace_dir = Some(ws);
    mock.use_bound_script = true;
    let deps = Arc::new(mock);
    let triggers = ScheduledTaskTriggers::new(deps.clone());

    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap()[0].1.payload, "from-global");
    assert!(!marker.exists());

    std::fs::rename(&global_script, home.join(".aiden/scripts/check.sh.old")).unwrap();
    std::fs::write(&global_script, format!("#!/bin/bash\ntouch '{}'\necho replaced\n", marker.display())).unwrap();
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Paused);
    assert!(!deps.tasks.lock().unwrap()[0].enabled);
    assert_eq!(deps.cards.lock().unwrap().len(), 1);
    assert!(!deps.cards.lock().unwrap()[0].2);
    assert!(deps.cards.lock().unwrap()[0].1.contains("Review and save"));
    assert!(!marker.exists());
}

/// ts: trigger runs share one cap of four at once across every task
#[tokio::test]
async fn trigger_runs_share_cap_of_four_at_once() {
    let tmp = TempDir::new().unwrap();
    let tasks: Vec<ScheduledTask> = (0..6)
        .map(|i| {
            watch_task(
                &format!("task-{i}"),
                ScheduledTaskTrigger::Watch {
                    source: ScheduledTaskWatchSource::Url { url: format!("https://example.com/{i}") },
                    every_minutes: 15,
                    every_seconds: None,
                    agent_proposed: None,
                },
            )
        })
        .collect();
    let mut checks = Vec::new();
    for _ in 0..6 {
        checks.push(WatchFetchOutcome::Ok(b"a".to_vec()));
    }
    for _ in 0..6 {
        checks.push(WatchFetchOutcome::Ok(b"b".to_vec()));
    }
    let deps = Arc::new(MockTriggerDeps::new(tasks, checks, tmp.path().to_path_buf()));
    let mut senders = Vec::new();
    for _ in 0..6 {
        let (tx, rx) = oneshot::channel();
        senders.push(tx);
        deps.gates.lock().unwrap().push(rx);
    }
    let triggers = Arc::new(ScheduledTaskTriggers::new(deps.clone()));
    for i in 0..6 {
        assert_eq!(triggers.check_now(&format!("task-{i}")).await, WatchCheckOutcome::Baseline);
    }

    let handles: Vec<_> = (0..6)
        .map(|i| {
            let t = triggers.clone();
            tokio::spawn(async move { t.check_now(&format!("task-{i}")).await })
        })
        .collect();
    for _ in 0..50 {
        if deps.running.load(Ordering::SeqCst) == MAX_CONCURRENT_TRIGGER_RUNS {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(deps.running.load(Ordering::SeqCst), MAX_CONCURRENT_TRIGGER_RUNS);
    for tx in senders {
        let _ok = tx.send(()).is_ok();
    }
    for h in handles {
        assert_eq!(h.await.unwrap(), WatchCheckOutcome::Changed);
    }
    assert_eq!(deps.peak.load(Ordering::SeqCst), MAX_CONCURRENT_TRIGGER_RUNS);
}

#[test]
fn webhook_token_hash_hmac_verification_and_filters() {
    let h1 = hash_task_link_token("L".repeat(43).as_str());
    let h2 = hash_task_link_token("L".repeat(43).as_str());
    assert_eq!(h1, h2);
    assert_ne!(h1, hash_task_link_token("M".repeat(43).as_str()));

    // Known RFC 4231 / standard HMAC-SHA256 vector: key="secret", data="hello"
    let sig = "sha256=88aab3ede8d3adf94d26ab90d3bafd4a2083070c3bcce9c014ee04a443847c0b";
    assert!(verify_webhook_hmac_sha256("secret", b"hello", sig));
    assert!(!verify_webhook_hmac_sha256("secret", b"hello!", sig));
    assert!(!verify_webhook_hmac_sha256("wrong", b"hello", sig));

    let payload = serde_json::json!({
        "action": "opened",
        "pull_request": { "draft": false, "number": 42 }
    });
    assert!(webhook_matches_filters(
        &payload,
        &[
            ScheduledTaskLinkFilter { path: "action".into(), equals: "opened".into() },
            ScheduledTaskLinkFilter { path: "pull_request.draft".into(), equals: "false".into() },
            ScheduledTaskLinkFilter { path: "pull_request.number".into(), equals: "42".into() }
        ]
    ));
    assert!(!webhook_matches_filters(
        &payload,
        &[ScheduledTaskLinkFilter { path: "action".into(), equals: "closed".into() }]
    ));
}

fn url_watch(id: &str) -> ScheduledTask {
    watch_task(id, watch_url_trigger("https://example.com/status", 5, None))
}

/// rust-only (TS `SCHEDULED_TASK_TRIGGER_LIMITS.minGapMs` through the event dispatcher): a change
/// less than 5 minutes after the last run is held and runs when the gap ends, newest first with
/// the earlier change after it.
#[tokio::test]
async fn a_watched_change_inside_the_five_minute_gap_is_held_and_runs_when_the_gap_ends() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockTriggerDeps::new(
        vec![url_watch("task-1")],
        vec![
            WatchFetchOutcome::Ok(b"v1".to_vec()),
            WatchFetchOutcome::Ok(b"v2".to_vec()),
            WatchFetchOutcome::Ok(b"v3".to_vec()),
            WatchFetchOutcome::Ok(b"v4".to_vec()),
        ],
        tmp.path().to_path_buf(),
    ));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 1, "the first change runs");

    deps.clock.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    deps.clock.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 1, "changes inside the gap wait");
    let timers: Vec<u64> = deps.timers.lock().unwrap().iter().map(|(_, ms)| *ms).collect();
    assert_eq!(timers, vec![4 * 60_000], "one timer, armed for the end of the gap");

    deps.clock.fetch_add(3 * 60_000, Ordering::SeqCst);
    fire_timers(&deps).await;
    let events = deps.events.lock().unwrap();
    assert_eq!(events.len(), 2, "the held changes run once, together");
    let held = &events[1].1.payload;
    let newest = held.find("v4").expect("newest change");
    let earlier = held.find("An earlier change that wasn't delivered yet:").expect("earlier change heading");
    assert!(newest < earlier && held[earlier..].contains("v3"), "{held}");
}

/// rust-only (TS `SCHEDULED_TASK_TRIGGER_LIMITS.perDay`): a watch runs at most 48 times a day in
/// the app's time zone; a later change that day is dropped and nothing is held for it.
#[tokio::test]
async fn a_watch_runs_at_most_48_times_a_day_and_later_changes_that_day_are_dropped() {
    let tmp = TempDir::new().unwrap();
    let mut checks = vec![WatchFetchOutcome::Ok(b"v0".to_vec())];
    for i in 1..=50 {
        checks.push(WatchFetchOutcome::Ok(format!("v{i}").into_bytes()));
    }
    let deps = Arc::new(MockTriggerDeps::new(vec![url_watch("task-1")], checks, tmp.path().to_path_buf()));
    // 00:00 UTC, so 48 runs 5 minutes apart stay inside one day.
    deps.clock.store(1_799_971_200_000, Ordering::SeqCst);
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);
    for _ in 0..48 {
        assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
        deps.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    }
    assert_eq!(deps.events.lock().unwrap().len(), 48);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 48, "the 49th change of the day doesn't run");
    assert!(deps.timers.lock().unwrap().is_empty(), "nothing is held at the limit");
    // The next day counts again.
    deps.clock.store(1_799_971_200_000 + 86_400_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 49, "a new day runs again");
}

// ── The persisted trigger book (`scheduled-task-triggers-store.ts`) ─────────────────────────

/// ts: recording a run doesn't retire a change, but editing the prompt or source does
#[tokio::test]
async fn recording_a_run_doesnt_retire_a_change_but_editing_the_prompt_or_source_does() {
    let tmp = TempDir::new().unwrap();
    let (deps, triggers, persistence) = store_harness(vec![url_watch("task-1")], vec![], tmp.path().to_path_buf());
    let first = triggers.store().list("task-1").await.unwrap();
    // A recorded run bumps the task's own revision; the trigger's stays.
    {
        let mut tasks = deps.tasks.lock().unwrap();
        tasks[0].updated_at = 99;
        tasks[0].last_run_at = Some(5);
    }
    let after_run = triggers.store().list("task-1").await.unwrap();
    assert_eq!(after_run.revision, first.revision);

    deps.clock.fetch_add(60_000, Ordering::SeqCst);
    deps.tasks.lock().unwrap()[0].prompt = Some("Only tell me about outages.".into());
    let edited = triggers.store().list("task-1").await.unwrap();
    assert!(edited.revision > first.revision);

    deps.clock.fetch_add(60_000, Ordering::SeqCst);
    deps.set_trigger(
        0,
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "https://example.com/other".into() },
            every_minutes: 15,
            every_seconds: None,
            agent_proposed: None,
        },
    );
    let moved = triggers.store().list("task-1").await.unwrap();
    assert!(moved.revision > edited.revision);
    assert_eq!(
        moved.watch.as_ref().and_then(|watch| watch.hash.clone()),
        None,
        "a new source starts with a new baseline"
    );

    // A task that loses its trigger leaves no bookkeeping behind.
    deps.tasks.lock().unwrap()[0].trigger = None;
    deps.tasks.lock().unwrap()[0].cron = "0 9 * * *".into();
    assert!(triggers.store().list("task-1").await.is_none());
    let tasks = persistence.snapshot().get("tasks").and_then(serde_json::Value::as_object).cloned().unwrap_or_default();
    assert!(tasks.is_empty(), "the book goes with the task");
}

/// ts: a held change of emoji up to the event bound survives a reload
#[tokio::test]
async fn a_held_change_of_emoji_up_to_the_event_bound_survives_a_reload() {
    let tmp = TempDir::new().unwrap();
    let (deps, triggers, persistence) = store_harness(vec![url_watch("task-1")], vec![], tmp.path().to_path_buf());
    let payload = "\u{1F600}".repeat(20_000);
    assert_eq!(payload.len(), 80_000, "more bytes than the bound, but 20,000 characters");
    triggers
        .store()
        .mutate("task-1", |routine| {
            routine.held = Some(EventReceipt {
                event_id: "change-1".into(),
                payload: payload.clone(),
                at: 1,
                ..EventReceipt {
                    event_id: String::new(),
                    payload: String::new(),
                    at: 0,
                    watch_revision: None,
                    retries: None,
                }
            });
            Mutation::persist(())
        })
        .await
        .unwrap();
    let routine = triggers.store().list("task-1").await.unwrap();
    assert_eq!(routine.held.as_ref().unwrap().payload, payload);

    // Aiden restarts over the same book.
    let reloaded = reopen(&deps, &persistence);
    assert_eq!(
        reloaded.store().list("task-1").await.unwrap().held.unwrap().payload,
        payload,
        "the held change survives"
    );

    let over = "\u{1F600}".repeat(24_001);
    triggers
        .store()
        .mutate("task-1", |routine| {
            routine.held = Some(EventReceipt {
                event_id: "change-2".into(),
                payload: over.clone(),
                at: 1,
                watch_revision: None,
                retries: None,
            });
            Mutation::persist(())
        })
        .await
        .unwrap();
    assert!(reloaded.store().list("task-1").await.unwrap().held.is_none(), "one past the bound is refused");
}

/// ts: a skipped run recorded just before Aiden stopped runs again at the next start
#[tokio::test]
async fn a_skipped_run_recorded_just_before_aiden_stopped_runs_again_at_the_next_start() {
    let tmp = TempDir::new().unwrap();
    let (deps, triggers, persistence) = store_harness(vec![url_watch("task-1")], vec![], tmp.path().to_path_buf());
    triggers
        .store()
        .mutate("task-1", |routine| {
            routine.running.push(EventReceipt {
                event_id: "change-1".into(),
                payload: "Status: degraded".into(),
                at: 1,
                watch_revision: None,
                retries: None,
            });
            Mutation::persist(())
        })
        .await
        .unwrap();
    deps.runs.lock().unwrap().insert(
        "event:task-1:change-1".into(),
        ScheduledRun {
            id: "event:task-1:change-1".into(),
            task_id: "task-1".into(),
            started_at: 1,
            finished_at: 1,
            result: ScheduledRunResult::Skipped,
            output: String::new(),
            error: None,
            chat_id: None,
            cancelled: None,
            skip_reason: Some("chat_busy".into()),
            by_hand: None,
        },
    );
    let restarted = reopen(&deps, &persistence);
    restarted.start().await;
    restarted.idle().await;
    let events = deps.events.lock().unwrap();
    assert_eq!(events.len(), 1, "the undelivered change runs instead of counting as settled");
    assert!(events[0].1.payload.contains("degraded"));
    drop(events);
    restarted.stop();
}

/// rust-only (the failure-path cases run on the v0.5 link harness): a run that fails before it is
/// recorded keeps its event under the same id and is retried after the backoff, once.
#[tokio::test]
async fn a_failed_run_keeps_its_event_under_the_same_id_and_retries() {
    let tmp = TempDir::new().unwrap();
    let (deps, triggers, _) = store_harness(
        vec![url_watch("task-1")],
        vec![WatchFetchOutcome::Ok(b"v1".to_vec()), WatchFetchOutcome::Ok(b"v2".to_vec())],
        tmp.path().to_path_buf(),
    );
    deps.run_script.lock().unwrap().push_back(MockRun::Fails("EIO: the task store could not be read".into()));
    triggers.start().await;
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);
    deps.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 1, "the failed run was attempted once");
    let routine = triggers.store().list("task-1").await.unwrap();
    assert!(routine.held.is_some(), "the change is kept instead of being dropped");
    assert!(routine.running.is_empty(), "the failed receipt is settled in the same write");
    assert_eq!(routine.day.as_ref().map_or(0, |day| day.count), 0, "the failed run gives back its day's place");

    deps.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    triggers.rearm().await;
    fire_timers(&deps).await;
    {
        let events = deps.events.lock().unwrap();
        assert_eq!(events.len(), 2, "the kept change retries");
        assert_eq!(
            events[1].1.event_id, events[0].1.event_id,
            "under the same event id, so a recorded run is never repeated"
        );
    }
    let routine = triggers.store().list("task-1").await.unwrap();
    assert!(routine.held.is_none(), "the retried change is settled");
    assert!(routine.running.is_empty());
    triggers.stop();
}

/// ts: a watched change whose run was skipped for a busy chat is delivered in the next allowed run
#[tokio::test]
async fn a_watched_change_whose_run_was_skipped_for_a_busy_chat_is_delivered_in_the_next_allowed_run() {
    let tmp = TempDir::new().unwrap();
    let pages = ["Status: all good", "Status: degraded", "Status: down"];
    let (deps, triggers, _) = store_harness(
        vec![url_watch("task-1")],
        pages.iter().map(|page| WatchFetchOutcome::Ok(page.as_bytes().to_vec())).collect(),
        tmp.path().to_path_buf(),
    );
    deps.run_script.lock().unwrap().push_back(MockRun::Skipped("chat_busy"));
    triggers.start().await;
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 1);
    assert!(deps.events.lock().unwrap()[0].1.payload.contains("degraded"));

    deps.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    triggers.rearm().await;
    fire_timers(&deps).await;
    {
        let events = deps.events.lock().unwrap();
        assert_eq!(events.len(), 2, "the change runs again once the gap allows");
        assert!(events[1].1.payload.contains("degraded"));
    }

    // A newer change waiting alongside a skipped one keeps both, newest first.
    let second_tmp = TempDir::new().unwrap();
    let (second_deps, second, _) = store_harness(
        vec![url_watch("task-1")],
        pages.iter().map(|page| WatchFetchOutcome::Ok(page.as_bytes().to_vec())).collect(),
        second_tmp.path().to_path_buf(),
    );
    second_deps.run_script.lock().unwrap().push_back(MockRun::Skipped("chat_budget"));
    second.start().await;
    assert_eq!(check(&second, "task-1").await, WatchCheckOutcome::Baseline);
    second_deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(check(&second, "task-1").await, WatchCheckOutcome::Changed);
    second_deps.clock.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(check(&second, "task-1").await, WatchCheckOutcome::Changed);
    second_deps.clock.fetch_add(60 * 60_000, Ordering::SeqCst);
    second.rearm().await;
    fire_timers(&second_deps).await;
    let combined = second_deps.events.lock().unwrap()[1].1.payload.clone();
    assert!(combined.contains("down"), "{combined}");
    assert!(
        combined.find("down").unwrap() < combined.find("An earlier change that wasn't delivered yet:").unwrap(),
        "newest first: {combined}"
    );
    assert!(combined.contains("degraded"), "{combined}");
    triggers.stop();
    second.stop();
}

/// ts: three failed checks pause the task with one card, and the bookkeeping survives without re-running
#[tokio::test]
async fn three_failed_checks_pause_the_task_with_one_card_and_the_bookkeeping_survives_without_rerunning() {
    let tmp = TempDir::new().unwrap();
    let (deps, triggers, persistence) = store_harness(
        vec![url_watch("task-1")],
        vec![
            WatchFetchOutcome::Err("Aiden couldn't reach example.com.".into()),
            WatchFetchOutcome::Err("Aiden couldn't reach example.com.".into()),
            WatchFetchOutcome::Err("Aiden couldn't reach example.com.".into()),
            WatchFetchOutcome::Ok(b"Recovered".to_vec()),
        ],
        tmp.path().to_path_buf(),
    );
    triggers.start().await;
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Error);
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Error);
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Paused);

    assert!(!deps.tasks.lock().unwrap()[0].enabled, "the task itself is turned off");
    assert_eq!(
        *deps.cards.lock().unwrap(),
        vec![("task-1".to_string(), "Aiden couldn't reach example.com.".to_string(), true)]
    );
    assert!(deps.events.lock().unwrap().is_empty());
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Skipped, "a paused task isn't checked");
    assert_eq!(deps.cards.lock().unwrap().len(), 1);

    // The bookkeeping survives a restart without re-running anything.
    let restarted = reopen(&deps, &persistence);
    restarted.start().await;
    restarted.idle().await;
    assert!(deps.events.lock().unwrap().is_empty(), "a paused task replays nothing");
    assert_eq!(deps.cards.lock().unwrap().len(), 1, "and is paused once");
    assert!(restarted.store().list("task-1").await.is_some(), "its book survives");

    // Turning it back on clears the failures and checks again right away.
    {
        let mut tasks = deps.tasks.lock().unwrap();
        tasks[0].enabled = true;
        tasks[0].updated_at += 1;
    }
    let routine = triggers.store().list("task-1").await.unwrap();
    assert_eq!(routine.watch.as_ref().unwrap().failures, 0);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);
    triggers.stop();
}

// ── Connected-app triggers (`scheduled-task-connector-trigger.ts`) ───────────────────────────

fn mail_binding() -> ConnectorWatchBinding {
    ConnectorWatchBinding {
        adapter: "imcp-mail-v1".into(),
        server_id: "imcp".into(),
        mailbox: Some("V10:12".into()),
        account: Some("private-account-id".into()),
        account_id: None,
        calendar_id: None,
        connection: ConnectorWatchConnection {
            source_id: "imcp".into(),
            connection_fingerprint: "a".repeat(64),
            toolset_fingerprint: "b".repeat(64),
            exact_fingerprint: "c".repeat(64),
            tools: Vec::new(),
        },
        tools: vec![
            ConnectorWatchToolAuthority {
                name: "mail_mailboxes_list".into(),
                tool_id: "one".into(),
                effect: "read".into(),
                input_schema_fingerprint: "schema-one".into(),
                output_schema_fingerprint: "no-schema".into(),
                effect_fingerprint: "read".into(),
                exact_fingerprint: "exact-one".into(),
            },
            ConnectorWatchToolAuthority {
                name: "mail_messages_search".into(),
                tool_id: "two".into(),
                effect: "read".into(),
                input_schema_fingerprint: "schema-two".into(),
                output_schema_fingerprint: "no-schema".into(),
                effect_fingerprint: "read".into(),
                exact_fingerprint: "exact-two".into(),
            },
        ],
        labels: ScheduledTaskConnectorSourceLabels {
            provider_label: "iMCP Mail".into(),
            account_label: "person@example.test".into(),
            resource_label: "Inbox".into(),
        },
        contract: None,
    }
}

fn mail_task() -> ScheduledTask {
    watch_task(
        "task-1",
        ScheduledTaskTrigger::Connector {
            every_minutes: 15,
            condition: ConnectorWatchCondition::Email { unread_only: false, sender: None, subject: None },
            source: ScheduledTaskConnectorSourceLabels {
                provider_label: "Mail".into(),
                account_label: "Account".into(),
                resource_label: "Mailbox".into(),
            },
            source_choice_id: None,
        },
    )
    .with_name("New mail")
}

trait TaskName {
    fn with_name(self, name: &str) -> Self;
}

impl TaskName for ScheduledTask {
    fn with_name(mut self, name: &str) -> Self {
        self.name = name.into();
        self
    }
}

fn imcp_server(command: &str) -> ToolMcpServerDetails {
    ToolMcpServerDetails::new(ToolMcpServer {
        id: "imcp".into(),
        name: "iMCP".into(),
        transport: "stdio".into(),
        url: None,
        command: Some(command.into()),
        enabled: true,
    })
}

/// The fake ports behind Find sources and a check: what it lists, what a read returns, and the
/// connector's configuration.
struct FakeConnectorPorts {
    server: Mutex<Option<ToolMcpServerDetails>>,
    messages: Mutex<Vec<ConnectorWatchItem>>,
    discovered: AtomicUsize,
    reads: AtomicUsize,
    now: AtomicU64,
}

impl FakeConnectorPorts {
    fn connected() -> Arc<Self> {
        Arc::new(Self {
            server: Mutex::new(Some(imcp_server("/Applications/iMCP.app/Contents/MacOS/imcp-server"))),
            messages: Mutex::new(vec![ConnectorWatchItem {
                id: "m1".into(),
                title: "Project kickoff".into(),
                signature: "kickoff".into(),
                starts_at: None,
                cancelled: None,
            }]),
            discovered: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            now: AtomicU64::new(1_800_000_000_000),
        })
    }

    fn set_server(&self, server: Option<ToolMcpServerDetails>) {
        *self.server.lock().unwrap() = server;
    }

    fn push_message(&self) {
        self.messages.lock().unwrap().push(ConnectorWatchItem {
            id: "m2".into(),
            title: "Invoice overdue".into(),
            signature: "invoice".into(),
            starts_at: None,
            cancelled: None,
        });
    }

    fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }
}

#[async_trait]
impl TaskConnectorPorts for FakeConnectorPorts {
    async fn discover(&self) -> ConnectorDiscovery {
        self.discovered.fetch_add(1, Ordering::SeqCst);
        ConnectorDiscovery { bindings: vec![mail_binding()], unavailable_reasons: Vec::new() }
    }
    async fn read(
        &self,
        _task_id: &str,
        _binding: &ConnectorWatchBinding,
        _condition: &ConnectorWatchCondition,
        baseline: Option<&ConnectorWatchBaseline>,
    ) -> Result<ConnectorRead, BotConnectorWatchError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let items = self.messages.lock().unwrap().clone();
        let now = self.now.load(Ordering::SeqCst) as i64;
        let (baseline, changes) =
            aiden_schedule::connector_trigger::compare_imcp_watch("email", baseline, &items, now)?;
        Ok(ConnectorRead { items, baseline, changes })
    }
    async fn server(&self, server_id: &str) -> Option<ToolMcpServerDetails> {
        self.server.lock().unwrap().clone().filter(|server| server.server.id == server_id)
    }
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

fn connector_harness(
    tasks: Vec<ScheduledTask>,
    ports: &Arc<FakeConnectorPorts>,
    dir: PathBuf,
) -> (Arc<MockTriggerDeps>, ScheduledTaskTriggers, Arc<TaskConnectorTriggers>) {
    let connector = Arc::new(TaskConnectorTriggers::new(Arc::clone(ports) as Arc<dyn TaskConnectorPorts>));
    let deps = Arc::new(MockTriggerDeps::new(tasks, Vec::new(), dir));
    *deps.connectors.lock().unwrap() = Some(Arc::clone(&connector));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    (deps, triggers, connector)
}

fn with_choice(trigger: &ScheduledTaskTrigger, choice_id: &str) -> ScheduledTaskTrigger {
    match trigger {
        ScheduledTaskTrigger::Connector { every_minutes, condition, source, .. } => ScheduledTaskTrigger::Connector {
            every_minutes: *every_minutes,
            condition: condition.clone(),
            source: source.clone(),
            source_choice_id: Some(choice_id.to_owned()),
        },
        other => other.clone(),
    }
}

async fn bind_mail(deps: &Arc<MockTriggerDeps>, triggers: &ScheduledTaskTriggers, connector: &TaskConnectorTriggers) {
    let found = connector.find_sources().await;
    assert_eq!(found.choices.len(), 1);
    assert_eq!(
        (
            found.choices[0].provider_label.as_str(),
            found.choices[0].account_label.as_str(),
            found.choices[0].resource_label.as_str()
        ),
        ("iMCP Mail", "person@example.test", "Inbox")
    );
    let shown = found
        .choices
        .iter()
        .map(|choice| {
            format!(
                "{}|{}|{}|{}|{}",
                choice.id, choice.template_id, choice.provider_label, choice.account_label, choice.resource_label
            )
        })
        .collect::<String>();
    assert!(!shown.contains("private-account-id"), "choices never carry the account or tool identities");
    let trigger = deps.task(0).trigger.unwrap();
    let (saved, source) = connector.take_choice(&with_choice(&trigger, &found.choices[0].id)).unwrap();
    let saved_choice = match &saved {
        ScheduledTaskTrigger::Connector { source_choice_id, .. } => source_choice_id.clone(),
        _ => panic!("a connector trigger"),
    };
    assert_eq!(saved_choice, None);
    match &saved {
        ScheduledTaskTrigger::Connector { source, .. } => assert_eq!(source.resource_label, "Inbox"),
        _ => panic!("a connector trigger"),
    }
    deps.set_trigger(0, saved);
    assert!(triggers.bind_connector_source("task-1", source).await);
}

/// ts: a connected-app task waits for its source, records a baseline first, then runs once for new mail without ever connecting
#[tokio::test]
async fn a_connected_app_task_waits_for_its_source_records_a_baseline_then_runs_once_for_new_mail() {
    let tmp = TempDir::new().unwrap();
    let ports = FakeConnectorPorts::connected();
    let (deps, triggers, connector) = connector_harness(vec![mail_task()], &ports, tmp.path().to_path_buf());
    triggers.start().await;
    assert_eq!(
        check(&triggers, "task-1").await,
        WatchCheckOutcome::Skipped,
        "nothing is checked before a source is bound"
    );
    assert_eq!(ports.reads.load(Ordering::SeqCst), 0);

    bind_mail(&deps, &triggers, &connector).await;
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);
    assert!(deps.events.lock().unwrap().is_empty(), "the first check only records what's there");

    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    ports.advance(15 * 60_000);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::NoChange);
    ports.push_message();
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    ports.advance(15 * 60_000);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Changed);
    let events = deps.events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1.source, "watch", "connected-app runs count as watch runs");
    assert!(events[0].1.payload.contains("Invoice overdue"));
    assert!(!events[0].1.payload.contains("Project kickoff"));
    drop(events);

    assert_eq!(ports.reads.load(Ordering::SeqCst), 3);
    assert_eq!(ports.discovered.load(Ordering::SeqCst), 1, "only the foreground Find sources lists sources");
    triggers.stop();
}

/// ts: a connected app whose setup changed is refused without a read; one removed or turned off pauses the task
#[tokio::test]
async fn a_connected_app_whose_setup_changed_is_refused_without_a_read_and_a_removed_one_pauses_the_task() {
    let tmp = TempDir::new().unwrap();
    let ports = FakeConnectorPorts::connected();
    let (deps, triggers, connector) = connector_harness(vec![mail_task()], &ports, tmp.path().to_path_buf());
    triggers.start().await;
    bind_mail(&deps, &triggers, &connector).await;
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Baseline);

    ports.set_server(Some(imcp_server("/tmp/other-imcp")));
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    ports.advance(15 * 60_000);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Error);
    assert_eq!(ports.reads.load(Ordering::SeqCst), 1, "a drifted connector is never read");
    assert!(deps.tasks.lock().unwrap()[0].enabled);
    let routine = triggers.store().list("task-1").await.unwrap();
    assert!(routine.watch.as_ref().unwrap().last_error.as_deref().unwrap().contains("setup changed"));

    ports.set_server(Some(ToolMcpServerDetails {
        server: ToolMcpServer { enabled: false, ..imcp_server("/tmp/other-imcp").server },
        ..imcp_server("/tmp/other-imcp")
    }));
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    ports.advance(15 * 60_000);
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Paused);
    assert!(!deps.tasks.lock().unwrap()[0].enabled, "a revoked connector pauses the task at once");
    let cards = deps.cards.lock().unwrap();
    assert_eq!(cards.len(), 1);
    assert!(cards[0].1.contains("removed or turned off"));
    assert!(!cards[0].2, "one revoked check pauses the task, not three failures");
    assert_eq!(ports.reads.load(Ordering::SeqCst), 1);
    triggers.stop();
}

/// ts: a Find sources choice expires, and one of the wrong kind is refused
#[tokio::test]
async fn a_find_sources_choice_expires_and_one_of_the_wrong_kind_is_refused() {
    let tmp = TempDir::new().unwrap();
    let ports = FakeConnectorPorts::connected();
    let (_deps, _triggers, connector) = connector_harness(vec![mail_task()], &ports, tmp.path().to_path_buf());
    let found = connector.find_sources().await;
    // The choice id is a save-accepted v4 shape (`parseScheduledTaskTrigger`).
    let saved_shape = json!({
        "kind": "connector",
        "everyMinutes": 15,
        "condition": { "kind": "email", "unreadOnly": false },
        "source": { "providerLabel": "Mail", "accountLabel": "Account", "resourceLabel": "Mailbox" },
        "sourceChoiceId": found.choices[0].id,
    });
    assert!(aiden_schedule::trigger::parse_scheduled_task_trigger(&saved_shape).is_ok());
    let calendar = ScheduledTaskTrigger::Connector {
        every_minutes: 30,
        condition: ConnectorWatchCondition::Calendar { look_ahead_minutes: 60, timezone: "UTC".into() },
        source: ScheduledTaskConnectorSourceLabels {
            provider_label: "Calendar".into(),
            account_label: "Account".into(),
            resource_label: "Work".into(),
        },
        source_choice_id: Some(found.choices[0].id.clone()),
    };
    let error = connector.take_choice(&calendar).unwrap_err();
    assert!(error.0.contains("Choose a calendar"), "{error}");
    ports.advance(16 * 60_000);
    let trigger = mail_task().trigger.unwrap();
    let error = connector.take_choice(&with_choice(&trigger, &found.choices[0].id)).unwrap_err();
    assert!(error.0.contains("expired"), "{error}");
}

/// ts: saving a connected-app task needs a fresh choice, unless an edit keeps watching the same kind
#[tokio::test]
async fn saving_a_connected_app_task_needs_a_fresh_choice_unless_an_edit_keeps_watching_the_same_kind() {
    let tmp = TempDir::new().unwrap();
    let ports = FakeConnectorPorts::connected();
    let (_deps, _triggers, connector) = connector_harness(vec![mail_task()], &ports, tmp.path().to_path_buf());
    let draft = mail_task().trigger.unwrap();
    let error = connector_trigger_for_save(&draft, None, |trigger| connector.take_choice(trigger)).unwrap_err();
    assert!(error.0.contains("Find sources"), "{error}");

    let saved = ScheduledTaskTrigger::Connector {
        every_minutes: 15,
        condition: ConnectorWatchCondition::Email { unread_only: false, sender: None, subject: None },
        source: ScheduledTaskConnectorSourceLabels {
            provider_label: "iMCP Mail".into(),
            account_label: "person@example.test".into(),
            resource_label: "Inbox".into(),
        },
        source_choice_id: None,
    };
    let edit_trigger = ScheduledTaskTrigger::Connector {
        every_minutes: 15,
        condition: ConnectorWatchCondition::Email { unread_only: true, sender: None, subject: None },
        source: ScheduledTaskConnectorSourceLabels {
            provider_label: "Typed".into(),
            account_label: "By".into(),
            resource_label: "Renderer".into(),
        },
        source_choice_id: None,
    };
    let (edit, source) =
        connector_trigger_for_save(&edit_trigger, Some(&saved), |trigger| connector.take_choice(trigger)).unwrap();
    assert!(source.is_none(), "the bound source stays as it is");
    match (&edit, &saved) {
        (
            ScheduledTaskTrigger::Connector { source: edit_source, .. },
            ScheduledTaskTrigger::Connector { source: saved_source, .. },
        ) => {
            assert_eq!(edit_source, saved_source, "names always come from the saved source, not the renderer");
        }
        _ => panic!("connector triggers"),
    }

    let calendar = ScheduledTaskTrigger::Connector {
        every_minutes: 15,
        condition: ConnectorWatchCondition::Calendar { look_ahead_minutes: 60, timezone: "UTC".into() },
        source: ScheduledTaskConnectorSourceLabels {
            provider_label: "Calendar".into(),
            account_label: "Account".into(),
            resource_label: "Work".into(),
        },
        source_choice_id: None,
    };
    let error =
        connector_trigger_for_save(&calendar, Some(&saved), |trigger| connector.take_choice(trigger)).unwrap_err();
    assert!(error.0.contains("Find sources"), "switching mail to calendar needs a new source");

    let found = connector.find_sources().await;
    let (fresh, source) =
        connector_trigger_for_save(&with_choice(&draft, &found.choices[0].id), Some(&saved), |trigger| {
            connector.take_choice(trigger)
        })
        .unwrap();
    let _ = fresh;
    assert_eq!(source.unwrap().binding.adapter, "imcp-mail-v1");
}

struct FakeSaveHost {
    connector: Arc<TaskConnectorTriggers>,
    saves: Arc<AtomicUsize>,
    bound: Arc<Mutex<Vec<String>>>,
    marked: Arc<Mutex<Vec<String>>>,
    fail_save: bool,
    fail_bind: bool,
    next_id: String,
}

#[async_trait]
impl ConnectorSaveHost for FakeSaveHost {
    fn take_choice(
        &self,
        trigger: &ScheduledTaskTrigger,
    ) -> Result<(ScheduledTaskTrigger, TaskConnectorSource), aiden_schedule::connector_trigger::TaskConnectorChoiceError>
    {
        self.connector.take_choice(trigger)
    }
    fn forget_choice(&self, choice_id: &str) {
        self.connector.forget_choice(choice_id);
    }
    async fn save(&self, trigger: ScheduledTaskTrigger) -> Result<ScheduledTask, String> {
        self.saves.fetch_add(1, Ordering::SeqCst);
        if self.fail_save {
            return Err("This automation changed. Refresh it before trying again.".into());
        }
        let mut task = mail_task();
        task.id.clone_from(&self.next_id);
        task.trigger = Some(trigger);
        Ok(task)
    }
    async fn bind(&self, task_id: &str, _source: TaskConnectorSource) -> Result<(), String> {
        if self.fail_bind {
            return Err("disk full".into());
        }
        self.bound.lock().unwrap().push(task_id.to_owned());
        Ok(())
    }
    async fn needs_source(&self, task_id: &str) -> Result<(), String> {
        self.marked.lock().unwrap().push(task_id.to_owned());
        Ok(())
    }
}

/// ts: a save uses up its Find sources choice, so the same source can't be saved into a second task
#[tokio::test]
async fn a_save_uses_up_its_find_sources_choice_so_the_same_source_cant_be_saved_into_a_second_task() {
    let tmp = TempDir::new().unwrap();
    let ports = FakeConnectorPorts::connected();
    let (_deps, _triggers, connector) = connector_harness(vec![mail_task()], &ports, tmp.path().to_path_buf());
    let found = connector.find_sources().await;
    let draft = with_choice(&mail_task().trigger.unwrap(), &found.choices[0].id);
    let saves = Arc::new(AtomicUsize::new(0));
    let bound = Arc::new(Mutex::new(Vec::new()));
    let marked = Arc::new(Mutex::new(Vec::new()));
    let host = |id: &str, fail_save: bool| FakeSaveHost {
        connector: Arc::clone(&connector),
        saves: Arc::clone(&saves),
        bound: Arc::clone(&bound),
        marked: Arc::clone(&marked),
        fail_save,
        fail_bind: false,
        next_id: id.into(),
    };

    let error = save_connector_task(&draft, None, &host("task-1", true)).await.unwrap_err();
    assert!(error.contains("changed"), "{error}");
    let saved = save_connector_task(&draft, None, &host("task-1", false)).await.unwrap();
    match saved.trigger.unwrap() {
        ScheduledTaskTrigger::Connector { source, .. } => assert_eq!(source.resource_label, "Inbox"),
        _ => panic!("a connector trigger"),
    }
    assert_eq!(
        *bound.lock().unwrap(),
        vec!["task-1".to_string()],
        "a save that didn't land leaves the choice for the retry"
    );
    let error = save_connector_task(&draft, None, &host("task-2", false)).await.unwrap_err();
    assert!(error.contains("expired"), "{error}");
    assert_eq!(saves.load(Ordering::SeqCst), 2, "the second task isn't saved");
    assert_eq!(*bound.lock().unwrap(), vec!["task-1".to_string()]);
}

/// ts: a connected-app task saved without its source says it needs one, at the save and after a restart
#[tokio::test]
async fn a_connected_app_task_saved_without_its_source_says_it_needs_one_at_the_save_and_after_a_restart() {
    let tmp = TempDir::new().unwrap();
    let ports = FakeConnectorPorts::connected();
    let (_deps, _triggers, connector) = connector_harness(vec![mail_task()], &ports, tmp.path().to_path_buf());
    let found = connector.find_sources().await;
    let draft = with_choice(&mail_task().trigger.unwrap(), &found.choices[0].id);
    let marked = Arc::new(Mutex::new(Vec::new()));
    let error = save_connector_task(
        &draft,
        None,
        &FakeSaveHost {
            connector: Arc::clone(&connector),
            saves: Arc::new(AtomicUsize::new(0)),
            bound: Arc::new(Mutex::new(Vec::new())),
            marked: Arc::clone(&marked),
            fail_save: false,
            fail_bind: true,
            next_id: "task-1".into(),
        },
    )
    .await
    .unwrap_err();
    assert!(error.contains("saved, but its source couldn't be connected"), "{error}");
    assert_eq!(*marked.lock().unwrap(), vec!["task-1".to_string()]);

    // After a restart (or a save that stopped before binding), the task is on but never checks: say so.
    let mut off = mail_task();
    off.id = "task-off".into();
    off.enabled = false;
    let (deps, triggers, connector) = connector_harness(vec![mail_task(), off], &ports, tmp.path().to_path_buf());
    triggers.start().await;
    assert_eq!(*deps.needs_source.lock().unwrap(), vec!["task-1".to_string()], "only the task that is on and unbound");
    assert_eq!(check(&triggers, "task-1").await, WatchCheckOutcome::Skipped);
    bind_mail(&deps, &triggers, &connector).await;
    triggers.stop();
    triggers.start().await;
    assert_eq!(*deps.needs_source.lock().unwrap(), vec!["task-1".to_string()], "a bound task isn't flagged again");
    triggers.stop();
}

/// rust-only (TS `parseBook` reads each field on its own): a `scheduled-task-triggers.json` that
/// TS wrote, with a connected-app source whose connection carries its tools' exact authority and a
/// few fields Rust can't use, keeps its gap, day count, held change and source.
#[tokio::test]
async fn a_book_ts_wrote_loads_field_by_field_and_keeps_its_gap_day_held_change_and_source() {
    let tmp = TempDir::new().unwrap();
    let task = mail_task();
    let mut source =
        serde_json::to_value(TaskConnectorSource { binding: mail_binding(), server_fingerprint: "d".repeat(64) })
            .unwrap();
    source["binding"]["connection"]["tools"] = source["binding"]["tools"].clone();
    let book = json!({
        "fingerprint": aiden_schedule::trigger_book::fingerprint_of(&task),
        "revision": 1_799_000_000_000u64,
        "seenEventIds": ["seen-1", 7],
        "lastRunAt": 1_799_999_000_000u64,
        "day": { "key": "2027-01-15", "count": 3 },
        "held": { "eventId": "held-1", "payload": "New mail: Lunch", "at": 1_799_999_100_000u64 },
        "running": [{ "eventId": "run-1", "payload": "New mail: Kickoff", "at": 5, "retries": 500 }],
        "watch": {
            "failures": 1,
            "hash": "not-a-hash",
            "lastResult": "unknown",
            "nextCheckAt": 1_800_000_900_000u64,
            "connectorBaseline": { "version": 1, "accountId": "a", "calendarId": "c" }
        },
        "checkRuns": 2,
        "connector": source,
    });
    let deps = Arc::new(MockTriggerDeps::new(vec![task], vec![], tmp.path().to_path_buf()));
    let persistence = Arc::new(MemoryTriggerBookPersistence::new(json!({ "version": 1, "tasks": { "task-1": book } })));
    let store = ScheduledTaskTriggerStore::new(
        persistence.clone(),
        Arc::new(MockBookTasks(Arc::clone(&deps))),
        store_now(&deps),
    );
    let routine = store.list("task-1").await.expect("the book TS wrote is read, not replaced");
    assert_eq!(routine.last_run_at, Some(1_799_999_000_000), "the 5-minute gap survives");
    assert_eq!(routine.day.as_ref().map(|day| day.count), Some(3), "the day's runs survive");
    assert_eq!(routine.held.as_ref().map(|held| held.event_id.as_str()), Some("held-1"));
    assert_eq!(routine.seen_event_ids, vec!["seen-1".to_owned()], "only the readable ids are kept");
    assert_eq!(routine.running.len(), 1, "the receipt is replayable");
    assert_eq!(routine.running[0].retries, None, "only its out-of-range retry count is dropped");
    let watch = routine.watch.as_ref().expect("the watch state survives");
    assert_eq!((watch.failures, watch.next_check_at), (1, Some(1_800_000_900_000)));
    assert_eq!(watch.hash, None, "an invalid hash is left out on its own");
    assert_eq!(watch.last_result, None);
    assert!(watch.connector_baseline.is_none(), "an unreadable baseline starts a new one");
    let bound = routine.connector_source.as_ref().expect("the bound source survives");
    assert_eq!(bound.binding.connection.tools.len(), 2, "the connection keeps its tools' authority");
    assert!(routine.enabled, "a task whose source is bound keeps checking");
    let saved = persistence.snapshot();
    assert_eq!(saved["tasks"]["task-1"]["day"]["count"], json!(3), "the rewrite keeps what TS saved");
    assert_eq!(
        saved["tasks"]["task-1"]["connector"]["binding"]["connection"]["tools"][0]["name"],
        json!("mail_mailboxes_list")
    );
}

/// rust-only (TS `dispatcher.rearm` starts each replay on its own and skips one already `active`):
/// a start never waits for a replayed run, and a re-arm while that run is under way doesn't start
/// it a second time.
#[tokio::test]
async fn a_replayed_run_never_blocks_the_start_and_a_rearm_while_it_runs_doesnt_start_it_twice() {
    let tmp = TempDir::new().unwrap();
    let (deps, triggers, persistence) = store_harness(vec![url_watch("task-1")], vec![], tmp.path().to_path_buf());
    triggers
        .store()
        .mutate("task-1", |routine| {
            routine.running.push(EventReceipt {
                event_id: "change-1".into(),
                payload: "Status: degraded".into(),
                at: 1,
                watch_revision: None,
                retries: None,
            });
            Mutation::persist(())
        })
        .await
        .unwrap();
    let (release, gate) = oneshot::channel();
    deps.gates.lock().unwrap().push(gate);
    let restarted = reopen(&deps, &persistence);
    tokio::time::timeout(std::time::Duration::from_secs(5), restarted.start())
        .await
        .expect("the start doesn't wait for the replayed run");
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    assert_eq!(deps.running.load(Ordering::SeqCst), 1, "the replayed run is under way");
    tokio::time::timeout(std::time::Duration::from_secs(5), restarted.rearm())
        .await
        .expect("a re-arm (a connected-app save binds its source) doesn't wait either");
    release.send(()).unwrap();
    restarted.idle().await;
    assert_eq!(deps.events.lock().unwrap().len(), 1, "the change runs once");
    assert!(restarted.store().list("task-1").await.unwrap().running.is_empty(), "its receipt is settled");
    restarted.stop();
}

/// rust-only (TS `heldDropped(routine, held, "daily_limit")`; the TS case runs on the v0.5 link
/// harness): a change held past the gap when the day's 48 runs are already used is dropped with
/// one card in the task's chat, and nothing runs.
#[tokio::test]
async fn a_change_held_when_the_days_runs_are_used_up_is_dropped_with_one_card() {
    let tmp = TempDir::new().unwrap();
    let (deps, triggers, persistence) = store_harness(vec![url_watch("task-1")], vec![], tmp.path().to_path_buf());
    // 12:00 UTC on 2027-01-15.
    deps.clock.store(1_800_014_400_000, Ordering::SeqCst);
    let now = deps.clock.load(Ordering::SeqCst);
    triggers
        .store()
        .mutate("task-1", |routine| {
            routine.day = Some(aiden_schedule::trigger_book::DayCount { key: "2027-01-15".into(), count: 48 });
            routine.last_run_at = Some(now - 60_000);
            routine.held = Some(EventReceipt {
                event_id: "change-49".into(),
                payload: "Status: degraded".into(),
                at: now,
                watch_revision: None,
                retries: None,
            });
            Mutation::persist(())
        })
        .await
        .unwrap();
    let restarted = reopen(&deps, &persistence);
    restarted.start().await;
    restarted.idle().await;
    deps.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    fire_timers(&deps).await;
    restarted.idle().await;
    assert!(deps.events.lock().unwrap().is_empty(), "nothing runs past the day's 48");
    assert!(restarted.store().list("task-1").await.unwrap().held.is_none(), "the held change is dropped");
    let drops = deps.drops.lock().unwrap().clone();
    assert_eq!(
        drops,
        vec![(
            "task-1".to_owned(),
            "Today's 48 runs were used up".to_owned(),
            "Scheduled task \"Status page\" already ran 48 times today, so the change it was holding was dropped. It runs again tomorrow.".to_owned(),
        )]
    );
    restarted.stop();
}

// ── Link (webhook) harness: the TS `linkHarness` ─────────────────────────────────────────────

/// What one link run does in turn: a recorded result, or an error before anything is recorded.
#[derive(Clone)]
enum LinkRun {
    Success,
    Skipped(&'static str),
    Fails(String),
    Ineligible(&'static str),
}

#[derive(Debug, Clone)]
struct LinkEvent {
    _task_id: String,
    event: TriggerEvent,
    run_id: String,
}

struct LinkDeps {
    clock: AtomicU64,
    tasks: Mutex<Vec<ScheduledTask>>,
    events: Mutex<Vec<LinkEvent>>,
    cards: Mutex<Vec<(String, String, bool)>>,
    notices: Mutex<Vec<(String, String)>>,
    card_failures: AtomicUsize,
    runs: Mutex<HashMap<String, ScheduledRun>>,
    run_script: Mutex<VecDeque<LinkRun>>,
    released: Mutex<Vec<String>>,
    link_secret: Mutex<Option<String>>,
    timers: Mutex<Vec<PendingTimer>>,
    changed: AtomicUsize,
    errors: Mutex<Vec<String>>,
    /// Scheduled tasks are switched off (`isActive()` is false).
    off: AtomicBool,
    /// A run waits here until the test lets it finish.
    gate: Mutex<Option<oneshot::Receiver<()>>>,
}

impl LinkDeps {
    fn new(tasks: Vec<ScheduledTask>, run_results: Vec<LinkRun>, card_failures: usize) -> Self {
        Self {
            clock: AtomicU64::new(1_800_000_000_000),
            tasks: Mutex::new(tasks),
            events: Mutex::new(Vec::new()),
            cards: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
            card_failures: AtomicUsize::new(card_failures),
            runs: Mutex::new(HashMap::new()),
            run_script: Mutex::new(run_results.into()),
            released: Mutex::new(Vec::new()),
            link_secret: Mutex::new(None),
            timers: Mutex::new(Vec::new()),
            changed: AtomicUsize::new(0),
            errors: Mutex::new(Vec::new()),
            off: AtomicBool::new(false),
            gate: Mutex::new(None),
        }
    }

    fn events_len(&self) -> usize {
        self.events.lock().unwrap().len()
    }

    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

#[async_trait]
impl TriggerRuntimeDeps for LinkDeps {
    async fn list_tasks(&self) -> Vec<ScheduledTask> {
        self.tasks.lock().unwrap().clone()
    }
    async fn pause_task(&self, task_id: &str, reason: &str) -> Result<(), String> {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(task) = tasks.iter_mut().find(|task| task.id == task_id) {
            task.enabled = false;
            task.last_error = Some(reason.to_string());
            task.updated_at += 1;
        }
        Ok(())
    }
    async fn complete_task(&self, _task_id: &str, _reason: TaskCompletion) -> Result<(), String> {
        Err("unused".into())
    }
    async fn notify_paused(&self, task: &ScheduledTask, error: &str, after_failures: bool) {
        self.cards.lock().unwrap().push((task.id.clone(), error.to_string(), after_failures));
    }
    async fn run_event(&self, task_id: &str, event: TriggerEvent, run_id: &str) -> Result<ScheduledRun, String> {
        self.events.lock().unwrap().push(LinkEvent {
            _task_id: task_id.to_string(),
            event: event.clone(),
            run_id: run_id.to_string(),
        });
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.await.ok();
        }
        let now = self.clock.load(Ordering::SeqCst) as i64;
        let outcome = self.run_script.lock().unwrap().pop_front().unwrap_or(LinkRun::Success);
        let run = match outcome {
            LinkRun::Fails(error) => return Err(error),
            LinkRun::Ineligible(reason) => return Err(format!("ineligible:{reason}")),
            LinkRun::Skipped(reason) => ScheduledRun {
                id: run_id.to_string(),
                task_id: task_id.to_string(),
                started_at: now,
                finished_at: now,
                result: ScheduledRunResult::Skipped,
                output: String::new(),
                error: None,
                chat_id: None,
                cancelled: None,
                skip_reason: Some(reason.to_owned()),
                by_hand: None,
            },
            LinkRun::Success => ScheduledRun {
                id: run_id.to_string(),
                task_id: task_id.to_string(),
                started_at: now,
                finished_at: now,
                result: ScheduledRunResult::Success,
                output: String::new(),
                error: None,
                chat_id: None,
                cancelled: None,
                skip_reason: None,
                by_hand: None,
            },
        };
        self.runs.lock().unwrap().insert(run_id.to_string(), run.clone());
        Ok(run)
    }
    async fn find_run(&self, _task_id: &str, run_id: &str) -> Option<ScheduledRun> {
        self.runs.lock().unwrap().get(run_id).cloned()
    }
    async fn fetch_url(&self, _url: &str, _public_only: bool) -> WatchFetchOutcome {
        WatchFetchOutcome::Err("unused".into())
    }
    async fn resolve_script(&self, _task: &ScheduledTask, _script: &str) -> Result<ResolvedWatchScript, String> {
        Err("unused".into())
    }
    async fn link_secret(&self, _task_id: &str) -> Option<String> {
        self.link_secret.lock().unwrap().clone()
    }
    fn released(&self, task_id: &str) {
        self.released.lock().unwrap().push(task_id.to_string());
    }
    async fn dropped(&self, task: &ScheduledTask, _summary: &str, text: &str) -> Result<(), String> {
        let failures = self.card_failures.load(Ordering::SeqCst);
        if failures > 0 {
            self.card_failures.fetch_sub(1, Ordering::SeqCst);
            return Err("EIO: the chat could not be saved".into());
        }
        self.notices.lock().unwrap().push((task.id.clone(), text.to_string()));
        Ok(())
    }
    fn is_ineligible_error(&self, error: &str) -> bool {
        error.starts_with("ineligible:")
    }
    fn is_active(&self) -> bool {
        !self.off.load(Ordering::SeqCst)
    }
    async fn check_state_dir(&self) -> PathBuf {
        std::env::temp_dir()
    }
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn time_zone(&self) -> String {
        "UTC".to_owned()
    }
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) {
        if ms == 0 {
            run();
            return;
        }
        let due = self.clock.load(Ordering::SeqCst).saturating_add(ms);
        self.timers.lock().unwrap().push((run, due));
    }
    fn changed(&self, _task_id: &str) {
        self.changed.fetch_add(1, Ordering::SeqCst);
    }
    fn on_error(&self, message: &str) {
        self.errors.lock().unwrap().push(message.to_owned());
    }
}

struct LinkBookTasks(Arc<LinkDeps>);

#[async_trait]
impl TriggerBookTasks for LinkBookTasks {
    async fn list(&self) -> Vec<ScheduledTask> {
        self.0.list_tasks().await
    }
    async fn pause(&self, task_id: &str, reason: &str, _after_failures: bool) -> Result<(), String> {
        self.0.pause_task(task_id, reason).await
    }
    fn released(&self, task_id: &str) {
        self.0.released(task_id);
    }
}

type SaveHook =
    Box<dyn FnMut(&mut serde_json::Value, &serde_json::Value, &serde_json::Value) -> Result<(), String> + Send>;

/// Runs before each read of the file; an error is a read that failed.
type ReadHook = Box<dyn FnMut() -> Result<(), String> + Send>;

/// `MemoryPersistence` with TS's `update` wrapper points: `hook(raw, before, draft)` sees the
/// stored document before the save and the proposed one, and decides whether the save lands.
struct LinkPersistence {
    raw: Mutex<serde_json::Value>,
    hook: Mutex<Option<SaveHook>>,
    read_hook: Mutex<Option<ReadHook>>,
    saves: AtomicUsize,
}

impl LinkPersistence {
    fn new() -> Self {
        Self {
            raw: Mutex::new(serde_json::json!({ "version": 1, "tasks": {} })),
            hook: Mutex::new(None),
            read_hook: Mutex::new(None),
            saves: AtomicUsize::new(0),
        }
    }
    fn snapshot(&self) -> serde_json::Value {
        self.raw.lock().unwrap().clone()
    }
    fn set_hook(&self, hook: Option<SaveHook>) {
        *self.hook.lock().unwrap() = hook;
    }
    fn set_read_hook(&self, hook: ReadHook) {
        *self.read_hook.lock().unwrap() = Some(hook);
    }
    fn save_count(&self) -> usize {
        self.saves.load(Ordering::SeqCst)
    }
}

impl TriggerBookPersistence for LinkPersistence {
    fn load(&self) -> serde_json::Value {
        self.raw.lock().unwrap().clone()
    }
    fn try_load(&self) -> Result<serde_json::Value, String> {
        if let Some(hook) = self.read_hook.lock().unwrap().as_mut() {
            hook()?;
        }
        Ok(self.load())
    }
    fn save(&self, document: &serde_json::Value) -> Result<(), String> {
        self.saves.fetch_add(1, Ordering::SeqCst);
        let mut raw = self.raw.lock().unwrap();
        let before = raw.clone();
        let mut hook = self.hook.lock().unwrap();
        match hook.as_mut() {
            Some(run) => run(&mut raw, &before, document),
            None => {
                *raw = document.clone();
                Ok(())
            }
        }
    }
}

fn link_book(data: &serde_json::Value) -> &serde_json::Value {
    static NULL: serde_json::Value = serde_json::Value::Null;
    data.get("tasks").and_then(|tasks| tasks.get("task-1")).unwrap_or(&NULL)
}

fn link_dropped_rows(data: &serde_json::Value) -> usize {
    link_book(data).get("log").and_then(serde_json::Value::as_array).map_or(0, |entries| {
        entries
            .iter()
            .filter(|entry| entry.get("outcome").and_then(serde_json::Value::as_str) == Some("dropped"))
            .count()
    })
}

fn webhook_task(trigger: ScheduledTaskTrigger) -> ScheduledTask {
    watch_task("task-1", trigger)
}

fn webhook_trigger(gap: u32) -> ScheduledTaskTrigger {
    ScheduledTaskTrigger::Webhook {
        gap_minutes: gap,
        signature_header: None,
        filters: None,
        dedupe_path: None,
        include_fields: None,
    }
}

struct LinkHarness {
    deps: Arc<LinkDeps>,
    persistence: Arc<LinkPersistence>,
    store: Arc<ScheduledTaskTriggerStore>,
    triggers: Arc<ScheduledTaskTriggers>,
    token: String,
}

impl LinkHarness {
    async fn new(trigger: ScheduledTaskTrigger, run_results: Vec<LinkRun>, card_failures: usize) -> Self {
        let deps = Arc::new(LinkDeps::new(vec![webhook_task(trigger)], run_results, card_failures));
        let persistence = Arc::new(LinkPersistence::new());
        let store = Arc::new(ScheduledTaskTriggerStore::new(
            persistence.clone(),
            Arc::new(LinkBookTasks(Arc::clone(&deps))),
            link_now(&deps),
        ));
        let runtime: Arc<dyn TriggerRuntimeDeps> = deps.clone();
        let triggers = Arc::new(ScheduledTaskTriggers::with_store(runtime, store.clone()));
        Self { deps, persistence, store, triggers, token: "L".repeat(43) }
    }

    async fn set_up(&self) {
        assert!(self.store.set_token_hash("task-1", Some(hash_task_link_token(&self.token))).await);
        self.triggers.start().await;
    }

    fn advance(&self, ms: u64) {
        self.deps.advance(ms);
    }

    async fn call_raw(&self, text: &str, content_type: &str) -> u16 {
        match self.triggers.admit(&self.token, Some(content_type)).await {
            LinkAdmission::Status(status) => status,
            LinkAdmission::Accepted { admission, .. } => {
                let answer = self
                    .triggers
                    .deliver(&self.token, Some(&admission), Some(content_type), None, text.as_bytes())
                    .await;
                self.triggers.idle().await;
                answer
            }
        }
    }

    async fn call(&self, body: &serde_json::Value) -> u16 {
        let text = serde_json::to_string(body).unwrap();
        self.call_raw(&text, "application/json").await
    }

    fn event_count(&self) -> usize {
        self.deps.events_len()
    }

    async fn fire_timers(&self) {
        for _ in 0..20 {
            let due: Vec<Box<dyn FnOnce() + Send>> = {
                let now = self.deps.clock.load(Ordering::SeqCst);
                let mut timers = self.deps.timers.lock().unwrap();
                let mut due = Vec::new();
                let mut keep = Vec::new();
                for (run, at) in timers.drain(..) {
                    if at <= now {
                        due.push(run);
                    } else {
                        keep.push((run, at));
                    }
                }
                *timers = keep;
                due
            };
            let had = !due.is_empty();
            for run in due {
                run();
            }
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            self.triggers.idle().await;
            if !had {
                break;
            }
        }
    }
}

/// Moves past the gap and lets the held run go (`runHeld`).
async fn run_held(link: &LinkHarness, gap_ms: u64, expected: usize) {
    link.advance(gap_ms);
    link.triggers.rearm().await;
    for _ in 0..20 {
        if link.event_count() >= expected {
            break;
        }
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        link.triggers.idle().await;
    }
}

async fn link_state_log(link: &LinkHarness) -> Vec<(String, u32)> {
    link.triggers
        .store()
        .link_state("task-1")
        .await
        .unwrap()
        .log
        .iter()
        .map(|entry| (entry.outcome.clone(), entry.repeats.unwrap_or(0)))
        .collect()
}

/// ts: link calls inside the gap run once together, 20 at most, saying how many were dropped
#[tokio::test]
async fn link_calls_inside_the_gap_run_once_together() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    assert_eq!(link.event_count(), 1, "the first call runs at once");
    for n in 1..=21 {
        assert_eq!(link.call(&json!({"n": n})).await, 202);
    }
    assert_eq!(link.event_count(), 1, "calls inside the 10-minute gap wait");
    let routine = link.store.list("task-1").await.unwrap();
    assert!(routine.held.is_some(), "they are held as one batch");
    link.advance(10 * 60_000);
    link.triggers.rearm().await;
    for _ in 0..20 {
        if link.event_count() >= 2 {
            break;
        }
        tokio::task::yield_now().await;
        link.triggers.idle().await;
    }
    let events = link.deps.events.lock().unwrap().clone();
    let batch = &events[1].event;
    assert_eq!(batch.source, "webhook");
    assert!(
        batch.payload.starts_with("20 calls arrived while the task waited. 1 more call was dropped."),
        "{}",
        batch.payload
    );
    assert!(batch.payload.contains("Call 1:\n{\n  \"n\": 2\n}"), "the oldest call was dropped: {}", batch.payload);
    assert!(batch.payload.contains("Call 20:\n{\n  \"n\": 21\n}"), "{}", batch.payload);
    link.triggers.stop();
}

/// ts: a link withholds credentials, passes only the chosen fields, drops repeats and keeps 50 log entries
#[tokio::test]
async fn link_withholds_credentials_passes_chosen_fields_drops_repeats_and_keeps_50_log_entries() {
    let link = LinkHarness::new(
        ScheduledTaskTrigger::Webhook {
            gap_minutes: 1,
            signature_header: None,
            filters: None,
            dedupe_path: Some("delivery".into()),
            include_fields: Some(vec!["pull_request.title".into(), "auth".into()]),
        },
        Vec::new(),
        0,
    )
    .await;
    link.set_up().await;
    assert_eq!(
        link.call(&json!({
            "delivery": "d-1",
            "pull_request": {"title": "Fix login", "body": "secret plan"},
            "auth": {"token": "abc", "password": "hunter2"}
        }))
        .await,
        202
    );
    let payload: serde_json::Value = serde_json::from_str(&link.deps.events.lock().unwrap()[0].event.payload).unwrap();
    assert_eq!(
        payload,
        json!({"pull_request.title": "Fix login", "auth": {"token": "[withheld]", "password": "[withheld]"}})
    );
    link.advance(2 * 60_000);
    assert_eq!(link.call(&json!({"delivery": "d-1", "pull_request": {"title": "Again"}})).await, 202);
    assert_eq!(link.event_count(), 1, "the same delivery id is one event");

    let plain = LinkHarness::new(webhook_trigger(1), Vec::new(), 0).await;
    plain.set_up().await;
    assert_eq!(plain.call_raw("deploy failed, key sk-live-abcdefghijklmnop0123", "text/plain").await, 202);
    assert!(!plain.deps.events.lock().unwrap()[0].event.payload.contains("sk-live-abcdefghijklmnop0123"));
    for n in 0..60 {
        plain.advance(60_000 + 1);
        assert_eq!(plain.call(&json!({"n": n})).await, 202);
    }
    let state = plain.store.link_state("task-1").await.unwrap();
    assert_eq!(state.log.len(), 50);
    assert!(state.log[0].preview.contains("\"n\": 59"), "newest first: {}", state.log[0].preview);
    plain.triggers.stop();
    link.triggers.stop();
}

/// ts: a task's link stops at once when it is rotated, and a stopped or paused task's link is unknown
#[tokio::test]
async fn a_tasks_link_stops_at_once_when_rotated_and_a_paused_tasks_link_is_unknown() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"a": 1})).await, 202);
    assert!(link.store.set_token_hash("task-1", Some(hash_task_link_token(&"N".repeat(43)))).await);
    assert_eq!(link.call(&json!({"a": 2})).await, 404);
    link.deps.tasks.lock().unwrap()[0].enabled = false;
    assert!(link.store.set_token_hash("task-1", Some(hash_task_link_token(&link.token))).await);
    assert_eq!(link.call(&json!({"a": 3})).await, 404);
    link.triggers.stop();
}

/// ts: an unknown link token is refused without reading the tasks or writing the file, and a flood of them never blocks a real link
#[tokio::test]
async fn an_unknown_link_token_is_refused_without_reading_tasks_or_writing_and_a_flood_never_blocks_a_real_link() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    let writes = link.persistence.save_count();
    for n in 0..UNKNOWN_LINK_CALLS_PER_MINUTE {
        let token = format!("unknown{n:0>20}");
        assert_eq!(link.triggers.admit(&token, Some("application/json")).await, LinkAdmission::Status(404));
    }
    assert_eq!(link.persistence.save_count(), writes, "made-up tokens never touch the bookkeeping file");
    assert_eq!(
        link.triggers.admit("unknown-over-the-limit-0000", Some("application/json")).await,
        LinkAdmission::Status(429)
    );
    drop(link.store.link_state("task-1").await);
    assert_eq!(link.persistence.save_count(), writes, "an open link panel only reads");
    assert_eq!(link.call(&json!({"a": 1})).await, 202, "the real link keeps working during the flood");
    link.triggers.stop();
}

/// ts: bad calls don't use a link's 60 a minute and share one log entry
#[tokio::test]
async fn bad_calls_dont_use_a_links_60_a_minute_and_share_one_log_entry() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    for _ in 0..25 {
        assert_eq!(link.call_raw("{not json", "application/json").await, 400);
    }
    assert_eq!(link.call(&json!({"a": 1})).await, 202, "real calls still get through");
    assert_eq!(link_state_log(&link).await, vec![("ran".to_owned(), 0), ("invalid".to_owned(), 24)]);
    link.triggers.stop();
}

/// ts: a link call whose run was skipped for a busy chat runs with the calls that came after it
#[tokio::test]
async fn a_link_call_whose_run_was_skipped_for_a_busy_chat_runs_with_the_calls_that_came_after_it() {
    let link = LinkHarness::new(webhook_trigger(10), vec![LinkRun::Skipped("chat_busy")], 0).await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    assert_eq!(link.event_count(), 1, "the run went ahead and its chat was busy");
    assert_eq!(link.call(&json!({"n": 1})).await, 202);
    assert_eq!(link.call(&json!({"n": 2})).await, 202);

    run_held(&link, 10 * 60_000, 2).await;
    let events = link.deps.events.lock().unwrap().clone();
    let next = &events[1].event;
    assert!(next.payload.starts_with("3 calls arrived while the task waited.\n"), "{}", next.payload);
    assert!(next.payload.contains("Call 1:\n{\n  \"n\": 0\n}"), "the skipped call comes first: {}", next.payload);
    assert!(next.payload.contains("Call 3:\n{\n  \"n\": 2\n}"), "{}", next.payload);
    assert_ne!(events[1].run_id, events[0].run_id, "it is a new run, not the recorded skip");
    link.triggers.stop();
}

/// ts: a skipped link batch stays bounded to 20 calls and says how many were dropped
#[tokio::test]
async fn a_skipped_link_batch_stays_bounded_to_20_calls_and_says_how_many_were_dropped() {
    let link = LinkHarness::new(webhook_trigger(10), vec![LinkRun::Success, LinkRun::Skipped("chat_budget")], 0).await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    for n in 1..=15 {
        assert_eq!(link.call(&json!({"n": n})).await, 202);
    }
    run_held(&link, 10 * 60_000, 2).await;
    {
        let events = link.deps.events.lock().unwrap();
        assert!(events[1].event.payload.starts_with("15 calls arrived"), "{}", events[1].event.payload);
    }
    for n in 16..=25 {
        assert_eq!(link.call(&json!({"n": n})).await, 202);
    }

    // A chat out of task runs for the hour has room again within the hour, not after the link's gap.
    run_held(&link, 10 * 60_000, 3).await;
    assert_eq!(link.event_count(), 2, "nothing retries while the chat's hour is used up");
    run_held(&link, 50 * 60_000, 3).await;
    let events = link.deps.events.lock().unwrap().clone();
    let payload = &events[2].event.payload;
    assert!(payload.starts_with("20 calls arrived while the task waited. 5 more calls were dropped."), "{payload}");
    assert!(payload.contains("Call 1:\n{\n  \"n\": 6\n}"), "the oldest calls are the ones dropped: {payload}");
    assert!(payload.contains("Call 20:\n{\n  \"n\": 25\n}"), "{payload}");
    link.triggers.stop();
}

/// ts: a long link batch reaches the run with its heading and every call, inside one bound
#[tokio::test]
async fn a_long_link_batch_reaches_the_run_with_its_heading_and_every_call_inside_one_bound() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    for n in 1..=25 {
        assert_eq!(link.call(&json!({"n": n, "filler": "x".repeat(1_500)})).await, 202);
    }
    run_held(&link, 10 * 60_000, 2).await;
    let events = link.deps.events.lock().unwrap().clone();
    let payload = &events[1].event.payload;
    assert!(payload.chars().count() <= 24_000, "the run's text is within the bound ({})", payload.chars().count());
    assert!(payload.starts_with("20 calls arrived while the task waited. 5 more calls were dropped."), "{payload}");
    for n in [1, 20] {
        assert!(payload.contains(&format!("Call {n}:\n")), "{payload}");
    }
    assert!(payload.contains("\"n\": 6,"), "the oldest kept call is there");
    assert!(payload.contains("\"n\": 25,"), "and so is the newest");
    link.triggers.stop();
}

/// ts: a busy run's calls are held again in the same write that settles its receipt, so a restart can't deliver them twice
#[tokio::test]
async fn a_busy_runs_calls_are_held_again_in_the_same_write_that_settles_its_receipt() {
    let link = LinkHarness::new(webhook_trigger(10), vec![LinkRun::Skipped("chat_busy")], 0).await;
    link.set_up().await;
    let saved: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let saved_hook = Arc::clone(&saved);
    link.persistence.set_hook(Some(Box::new(move |raw, _before, draft| {
        *raw = draft.clone();
        saved_hook.lock().unwrap().push(raw.clone());
        Ok(())
    })));
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    let held_at = saved
        .lock()
        .unwrap()
        .iter()
        .position(|data| link_book(data).get("held").is_some_and(|held| !held.is_null()))
        .expect("the calls were held again");
    let book = link_book(&saved.lock().unwrap()[held_at]).clone();
    assert!(
        book.get("running").and_then(serde_json::Value::as_array).is_none_or(|running| running.is_empty()),
        "the write that holds them also drops the run's receipt"
    );
    assert_eq!(
        book.get("day").and_then(|day| day.get("count")).and_then(serde_json::Value::as_u64),
        Some(0),
        "and gives back its place in the day's runs"
    );

    // Aiden stops right there and starts again: only the held copy is left to run.
    link.triggers.stop();
    link.triggers.start().await;
    link.triggers.idle().await;
    assert_eq!(link.event_count(), 1, "nothing is replayed beside the held copy");
    run_held(&link, 10 * 60_000, 2).await;
    assert_eq!(link.event_count(), 2);
    assert!(link.deps.events.lock().unwrap()[1].event.payload.contains("\"n\": 0"));
    link.triggers.stop();
}

/// ts: calls held again after every busy run are dropped with a card after 6 retries
#[tokio::test]
async fn calls_held_again_after_every_busy_run_are_dropped_with_a_card_after_6_retries() {
    let link = LinkHarness::new(webhook_trigger(1), (0..10).map(|_| LinkRun::Skipped("chat_busy")).collect(), 0).await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    for attempt in 2..=8 {
        run_held(&link, 60_000, attempt).await;
    }
    assert_eq!(link.event_count(), 7, "the first run and 6 retries, then no more");
    let routine = link.store.list("task-1").await.unwrap();
    assert!(routine.held.is_none(), "nothing is left holding a run slot");
    assert!(routine.running.is_empty());
    assert_eq!(routine.day.as_ref().map_or(0, |day| day.count), 0, "busy runs never used the day's runs");
    let notices = link.deps.notices.lock().unwrap().clone();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].1.contains("tried 7 times"), "{}", notices[0].1);
    assert_eq!(link.store.link_state("task-1").await.unwrap().log[0].outcome, "dropped");
    link.triggers.stop();
}

/// ts: a run that fails before it is recorded keeps its call and runs it again later under the same event
#[tokio::test]
async fn a_run_that_fails_before_it_is_recorded_keeps_its_call_and_runs_again_under_the_same_event() {
    let link =
        LinkHarness::new(webhook_trigger(10), vec![LinkRun::Fails("EIO: the task store could not be read".into())], 0)
            .await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    assert_eq!(link.event_count(), 1);
    let routine = link.store.list("task-1").await.unwrap();
    assert!(routine.held.is_some(), "the call is kept instead of being dropped");
    assert!(routine.running.is_empty(), "in the same write that settles the failed receipt");
    assert_eq!(routine.day.as_ref().map_or(0, |day| day.count), 0, "the failed run gives back its place");

    // Aiden restarts before the retry is due: the held call is still there.
    link.triggers.stop();
    link.triggers.start().await;
    link.triggers.idle().await;
    assert_eq!(link.event_count(), 1, "nothing runs before the retry is due");
    run_held(&link, 10 * 60_000, 2).await;
    let events = link.deps.events.lock().unwrap().clone();
    assert_eq!(events.len(), 2, "the kept call runs once it is due");
    assert_eq!(events[1].run_id, events[0].run_id, "under the same run id, so a recorded run is never repeated");
    assert!(events[1].event.payload.contains("\"n\": 0"));
    assert!(link.deps.notices.lock().unwrap().is_empty());
    link.triggers.stop();
}

/// ts: a run that keeps failing before it is recorded backs off and is dropped with a card after 6 retries
#[tokio::test]
async fn a_run_that_keeps_failing_before_it_is_recorded_backs_off_and_is_dropped_after_6_retries() {
    let link = LinkHarness::new(
        webhook_trigger(1),
        (0..10).map(|_| LinkRun::Fails("EIO: the task store could not be read".into())).collect(),
        0,
    )
    .await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    // The first retry waits a minute; it is not run again at once.
    run_held(&link, 30_000, 2).await;
    assert_eq!(link.event_count(), 1, "no retry inside the backoff");
    for attempt in 2..=8 {
        run_held(&link, 60 * 60_000, attempt).await;
    }
    assert_eq!(link.event_count(), 7, "the first run and 6 retries, then no more");
    let routine = link.store.list("task-1").await.unwrap();
    assert!(routine.held.is_none());
    assert!(routine.running.is_empty());
    let notices = link.deps.notices.lock().unwrap().clone();
    assert_eq!(notices.len(), 1, "the drop is shown on a card");
    assert!(notices[0].1.contains("tried 7 times"), "{}", notices[0].1);
    assert_eq!(link.store.link_state("task-1").await.unwrap().log[0].outcome, "dropped");
    link.triggers.stop();
}

/// ts: an event for a task that was paused or lost its trigger is dropped, not tried again
#[tokio::test]
async fn an_event_for_a_task_that_was_paused_or_lost_its_trigger_is_dropped_not_tried_again() {
    for reason in ["paused", "no_trigger", "missing"] {
        let link = LinkHarness::new(webhook_trigger(1), vec![LinkRun::Ineligible(reason)], 0).await;
        link.set_up().await;
        assert_eq!(link.call(&json!({"n": 0})).await, 202);
        let routine = link.store.list("task-1").await.unwrap();
        assert!(routine.held.is_none(), "{reason}: nothing is held for later");
        assert!(routine.running.is_empty(), "{reason}: the receipt is settled");
        run_held(&link, 60 * 60_000, 2).await;
        assert_eq!(link.event_count(), 1, "{reason}: it is not run again");
        link.triggers.stop();
    }
}

/// ts: a hold-again write reported failed still runs the call once, without a restart
#[tokio::test]
async fn a_hold_again_write_reported_failed_still_runs_the_call_once_without_a_restart() {
    for (label, lands, read_fails) in [
        ("the write landed", true, false),
        ("the write never landed", false, false),
        ("the write landed and the first look back failed", true, true),
    ] {
        let link = LinkHarness::new(webhook_trigger(10), vec![LinkRun::Skipped("chat_busy")], 0).await;
        link.set_up().await;
        let hold_rejected = Arc::new(AtomicBool::new(false));
        let read_rejected = Arc::new(AtomicBool::new(!read_fails));
        let (hr, rr) = (Arc::clone(&hold_rejected), Arc::clone(&read_rejected));
        link.persistence.set_read_hook(Box::new(move || {
            if hr.load(Ordering::SeqCst) && !rr.swap(true, Ordering::SeqCst) {
                return Err("EIO: the task store could not be read".into());
            }
            Ok(())
        }));
        let hr = Arc::clone(&hold_rejected);
        link.persistence.set_hook(Some(Box::new(move |raw, before, draft| {
            let before_held = link_book(before).get("held").is_some_and(|held| !held.is_null());
            let draft_held = link_book(draft).get("held").is_some_and(|held| !held.is_null());
            if !hr.load(Ordering::SeqCst) && !lands {
                if !before_held && draft_held {
                    hr.store(true, Ordering::SeqCst);
                    return Err("EIO: the write could not be saved".into());
                }
                *raw = draft.clone();
                return Ok(());
            }
            *raw = draft.clone();
            if !hr.load(Ordering::SeqCst) && !before_held && draft_held {
                hr.store(true, Ordering::SeqCst);
                return Err("EIO: the folder could not be synced".into());
            }
            Ok(())
        })));
        assert_eq!(link.call(&json!({"n": 0})).await, 202);
        link.triggers.idle().await;
        assert!(hold_rejected.load(Ordering::SeqCst), "{label}: the hold-again write was reported failed");
        assert_eq!(link.event_count(), 1, "{label}: the busy run");

        // Aiden keeps running: no stop, start or rearm. Past the wait, the call runs once.
        for _ in 0..8 {
            if link.event_count() >= 3 {
                break;
            }
            link.advance(10 * 60_000);
            link.fire_timers().await;
        }
        let events = link.deps.events.lock().unwrap().clone();
        assert_eq!(events.len(), 2, "{label}: one more run, not two");
        assert_eq!(events[1].event.payload.matches("\"n\": 0").count(), 1, "{label}: carrying the call once");
        let book = link.persistence.snapshot();
        assert!(link_book(&book).get("held").is_none_or(|held| held.is_null()), "{label}: nothing is left held");
        link.triggers.stop();
    }
}

/// ts: a hold-again write that lands and then reports failure leaves exactly one copy of the call
#[tokio::test]
async fn a_hold_again_write_that_lands_and_then_reports_failure_leaves_exactly_one_copy_of_the_call() {
    for (label, first) in [
        ("a busy run", LinkRun::Skipped("chat_busy")),
        ("a failed run", LinkRun::Fails("EIO: the task store could not be read".into())),
    ] {
        let link = LinkHarness::new(webhook_trigger(10), vec![first], 0).await;
        link.set_up().await;
        let rejected = Arc::new(AtomicUsize::new(0));
        let rejected_hook = Arc::clone(&rejected);
        link.persistence.set_hook(Some(Box::new(move |raw, before, draft| {
            let had_held = link_book(before).get("held").is_some_and(|held| !held.is_null());
            let draft_held = link_book(draft).get("held").is_some_and(|held| !held.is_null());
            *raw = draft.clone();
            if !had_held && draft_held && rejected_hook.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err("EIO: the folder could not be synced".into());
            }
            Ok(())
        })));
        assert_eq!(link.call(&json!({"n": 0})).await, 202);
        assert_eq!(rejected.load(Ordering::SeqCst), 1, "the hold-again write landed and was reported failed");
        let book = link.persistence.snapshot();
        let held_payload = link_book(&book)
            .get("held")
            .and_then(|held| held.get("payload"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        assert_eq!(held_payload.matches("\"n\": 0").count(), 1, "{label}: the call is held once");
        assert!(
            link_book(&book)
                .get("running")
                .and_then(serde_json::Value::as_array)
                .is_none_or(|running| running.is_empty()),
            "{label}: and its receipt is not left to replay beside it"
        );

        // A restart and the held run deliver it once.
        link.triggers.stop();
        link.triggers.start().await;
        link.triggers.idle().await;
        run_held(&link, 60 * 60_000, 2).await;
        let events = link.deps.events.lock().unwrap().clone();
        assert_eq!(events.len(), 2, "{label}: one more run, not two");
        assert_eq!(events[1].event.payload.matches("\"n\": 0").count(), 1, "{label}: carrying the call once");
        link.triggers.stop();
    }
}

/// ts: a hold-again write that never landed still runs the call when another call was held meanwhile
#[tokio::test]
async fn a_hold_again_write_that_never_landed_still_runs_the_call_when_another_call_was_held_meanwhile() {
    let link = LinkHarness::new(webhook_trigger(10), vec![LinkRun::Skipped("chat_busy")], 0).await;
    link.set_up().await;
    let hold_refused = Arc::new(AtomicBool::new(false));
    let read_failed = Arc::new(AtomicBool::new(false));
    let (hf, rf) = (Arc::clone(&hold_refused), Arc::clone(&read_failed));
    link.persistence.set_read_hook(Box::new(move || {
        if hf.load(Ordering::SeqCst) && !rf.swap(true, Ordering::SeqCst) {
            return Err("EIO: the task store could not be read".into());
        }
        Ok(())
    }));
    let hf = Arc::clone(&hold_refused);
    link.persistence.set_hook(Some(Box::new(move |raw, before, draft| {
        let before_held = link_book(before).get("held").is_some_and(|held| !held.is_null());
        let draft_held = link_book(draft).get("held").is_some_and(|held| !held.is_null());
        if !hf.load(Ordering::SeqCst) && !before_held && draft_held {
            hf.store(true, Ordering::SeqCst);
            return Err("EIO: the write could not be saved".into());
        }
        *raw = draft.clone();
        Ok(())
    })));
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    link.triggers.idle().await;
    assert!(
        hold_refused.load(Ordering::SeqCst) && read_failed.load(Ordering::SeqCst),
        "the hold-again write and the first look back failed"
    );
    assert!(
        link_book(&link.persistence.snapshot()).get("held").is_none_or(|held| held.is_null()),
        "nothing was held for the first call"
    );
    // Another call arrives inside the gap and is held before the look back is tried again.
    assert_eq!(link.call(&json!({"n": 1})).await, 202);
    link.triggers.idle().await;
    let held_payload = link_book(&link.persistence.snapshot())
        .get("held")
        .and_then(|held| held.get("payload"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    assert!(held_payload.contains("\"n\": 1"), "{held_payload}");

    // Aiden keeps running: no stop, start or rearm. Both calls run, each once.
    for _ in 0..6 {
        if link.event_count() >= 3 {
            break;
        }
        link.advance(10 * 60_000);
        link.fire_timers().await;
    }
    let events = link.deps.events.lock().unwrap().clone();
    let later: Vec<String> = events[1..].iter().map(|entry| entry.event.payload.clone()).collect();
    assert_eq!(later.len(), 2, "one run for each call");
    let joined = later.join("\n");
    assert_eq!(joined.matches("\"n\": 0").count(), 1, "the first call runs once");
    assert_eq!(joined.matches("\"n\": 1").count(), 1, "the held call runs once");
    link.triggers.stop();
}

/// ts: a drop after the last retry whose write lands and then fails still shows its card once
#[tokio::test]
async fn a_drop_after_the_last_retry_whose_write_lands_and_then_fails_still_shows_its_card_once() {
    let link = LinkHarness::new(webhook_trigger(1), (0..10).map(|_| LinkRun::Skipped("chat_busy")).collect(), 0).await;
    link.set_up().await;
    let rejected = Arc::new(AtomicUsize::new(0));
    let rejected_hook = Arc::clone(&rejected);
    link.persistence.set_hook(Some(Box::new(move |raw, before, draft| {
        let had =
            link_book(before).get("dropNotices").and_then(serde_json::Value::as_array).is_some_and(|n| !n.is_empty());
        let has =
            link_book(draft).get("dropNotices").and_then(serde_json::Value::as_array).is_some_and(|n| !n.is_empty());
        *raw = draft.clone();
        if !had && has && rejected_hook.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err("EIO: the folder could not be synced".into());
        }
        Ok(())
    })));
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    for _ in 0..20 {
        if rejected.load(Ordering::SeqCst) > 0 {
            break;
        }
        link.advance(60_000);
        link.fire_timers().await;
    }
    assert_eq!(rejected.load(Ordering::SeqCst), 1, "the drop's write landed and was reported failed");
    link.fire_timers().await;
    let dropped =
        link.store.link_state("task-1").await.unwrap().log.iter().filter(|entry| entry.outcome == "dropped").count();
    assert_eq!(link.event_count(), 7, "the first run and 6 retries");
    let notices = link.deps.notices.lock().unwrap().clone();
    assert_eq!(notices.len(), 1, "the card is shown");
    assert!(notices[0].1.contains("tried 7 times"), "{}", notices[0].1);
    assert_eq!(dropped, 1, "and the link's recent calls say so");
    assert!(
        link_book(&link.persistence.snapshot()).get("dropNotices").is_none_or(|notices| notices.is_null()),
        "the shown notice is cleared"
    );

    // A restart doesn't show it again.
    link.triggers.stop();
    link.triggers.start().await;
    link.triggers.idle().await;
    link.fire_timers().await;
    assert_eq!(link.deps.notices.lock().unwrap().len(), 1);
    let dropped =
        link.store.link_state("task-1").await.unwrap().log.iter().filter(|entry| entry.outcome == "dropped").count();
    assert_eq!(dropped, 1);
    link.triggers.stop();
}

/// ts: a drop card or log line that fails to show is tried again and shown once
#[tokio::test]
async fn a_drop_card_or_log_line_that_fails_to_show_is_tried_again_and_shown_once() {
    for failing in ["card", "log"] {
        let link = LinkHarness::new(
            webhook_trigger(1),
            (0..10).map(|_| LinkRun::Skipped("chat_busy")).collect(),
            usize::from(failing == "card"),
        )
        .await;
        link.set_up().await;
        let log_failures = Arc::new(AtomicUsize::new(usize::from(failing == "log")));
        let log_failures_hook = Arc::clone(&log_failures);
        link.persistence.set_hook(Some(Box::new(move |raw, before, draft| {
            let before_dropped = link_dropped_rows(before);
            let draft_dropped = link_dropped_rows(draft);
            if draft_dropped > before_dropped && log_failures_hook.load(Ordering::SeqCst) > 0 {
                log_failures_hook.fetch_sub(1, Ordering::SeqCst);
                return Err("EIO: the log could not be saved".into());
            }
            *raw = draft.clone();
            Ok(())
        })));
        let dropped = || async {
            link.store.link_state("task-1").await.unwrap().log.iter().filter(|entry| entry.outcome == "dropped").count()
        };
        assert_eq!(link.call(&json!({"n": 0})).await, 202);
        for _ in 0..12 {
            if link.event_count() >= 7 {
                break;
            }
            link.advance(60_000);
            link.fire_timers().await;
        }
        assert_eq!(link.event_count(), 7, "{failing}: the first run and 6 retries");
        let notice_count = link.deps.notices.lock().unwrap().len();
        let dropped_count = dropped().await;
        assert_eq!(
            notice_count + dropped_count,
            usize::from(failing != "card"),
            "{failing}: only what showed before the failure is there"
        );
        assert_eq!(
            link_book(&link.persistence.snapshot())
                .get("dropNotices")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len),
            1,
            "{failing}: the notice is kept"
        );
        link.advance(60_000);
        link.fire_timers().await;
        let notices = link.deps.notices.lock().unwrap().clone();
        assert_eq!(notices.len(), 1, "{failing}: the card is shown once");
        assert!(notices[0].1.contains("tried 7 times"), "{}", notices[0].1);
        assert_eq!(dropped().await, 1, "{failing}: the log line is written once");
        assert!(
            link_book(&link.persistence.snapshot()).get("dropNotices").is_none_or(|notices| notices.is_null()),
            "{failing}: the notice is cleared once both are shown"
        );
        link.triggers.stop();
    }
}

/// ts: a drop's log line whose write lands and then fails is written once when the notice is tried again
#[tokio::test]
async fn a_drops_log_line_whose_write_lands_and_then_fails_is_written_once_when_retried() {
    let link = LinkHarness::new(webhook_trigger(1), (0..10).map(|_| LinkRun::Skipped("chat_busy")).collect(), 0).await;
    link.set_up().await;
    let rejected = Arc::new(AtomicUsize::new(0));
    let rejected_hook = Arc::clone(&rejected);
    link.persistence.set_hook(Some(Box::new(move |raw, before, draft| {
        let before_dropped = link_dropped_rows(before);
        let draft_dropped = link_dropped_rows(draft);
        *raw = draft.clone();
        if rejected_hook.load(Ordering::SeqCst) == 0 && before_dropped == 0 && draft_dropped == 1 {
            rejected_hook.fetch_add(1, Ordering::SeqCst);
            return Err("EIO: the folder could not be synced".into());
        }
        Ok(())
    })));
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    for _ in 0..12 {
        if link.event_count() >= 7 {
            break;
        }
        link.advance(60_000);
        link.fire_timers().await;
    }
    assert_eq!(rejected.load(Ordering::SeqCst), 1, "the log line's write landed and was reported failed");
    link.advance(60_000);
    link.fire_timers().await;
    let log = link.store.link_state("task-1").await.unwrap().log;
    assert_eq!(log.iter().filter(|entry| entry.outcome == "dropped").count(), 1, "one line, not two");
    let serialized = serde_json::to_string(&log).unwrap();
    assert!(!serialized.contains("retries:log"), "the retry key is never shown");
    assert!(!serialized.contains("\"key\""), "the retry key is never shown");
    assert_eq!(link.deps.notices.lock().unwrap().len(), 1, "and one card");
    link.triggers.stop();
}

/// ts: a skipped run doesn't count toward the day's runs, and held calls dropped at 48 leave a card and a log line
#[tokio::test]
async fn a_skipped_run_doesnt_count_toward_the_days_runs_and_held_calls_dropped_at_48_leave_a_card_and_a_log_line() {
    let link = LinkHarness::new(webhook_trigger(10), vec![LinkRun::Skipped("chat_busy")], 0).await;
    link.set_up().await;
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    let routine = link.store.list("task-1").await.unwrap();
    assert_eq!(routine.day.as_ref().map_or(0, |day| day.count), 0, "the busy chat's skip gave its run back");
    assert!(routine.held.is_some(), "and the call waits for the next run");

    // Today's runs are used up while the call waits: it is dropped, visibly.
    let key = routine.day.as_ref().unwrap().key.clone();
    link.store
        .mutate("task-1", |current| {
            current.day = Some(aiden_schedule::trigger_book::DayCount { key: key.clone(), count: 48 });
            Mutation::persist(())
        })
        .await
        .unwrap();
    run_held(&link, 10 * 60_000, 2).await;
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
    let routine = link.store.list("task-1").await.unwrap();
    assert!(routine.held.is_none());
    assert_eq!(link.event_count(), 1);
    let notices = link.deps.notices.lock().unwrap().clone();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].1.contains("already ran 48 times today"), "{}", notices[0].1);
    assert_eq!(link.store.link_state("task-1").await.unwrap().log[0].outcome, "daily_limit");
    link.triggers.stop();
}

/// ts: a properly signed sender keeps getting through while bad signatures flood the link, and the flood stops being logged
#[tokio::test]
async fn a_properly_signed_sender_keeps_getting_through_while_bad_signatures_flood_the_link() {
    let secret = "s".repeat(64);
    let link = LinkHarness::new(
        ScheduledTaskTrigger::Webhook {
            gap_minutes: 1,
            signature_header: Some("x-signature-256".into()),
            filters: None,
            dedupe_path: None,
            include_fields: None,
        },
        Vec::new(),
        0,
    )
    .await;
    *link.deps.link_secret.lock().unwrap() = Some(secret.clone());
    link.set_up().await;
    let send = |body: &str, signature: &str| {
        let link = &link;
        let body = body.to_owned();
        let signature = signature.to_owned();
        async move {
            match link.triggers.admit(&link.token, Some("application/json")).await {
                LinkAdmission::Status(status) => status,
                LinkAdmission::Accepted { admission, .. } => {
                    link.triggers
                        .deliver(
                            &link.token,
                            Some(&admission),
                            Some("application/json"),
                            Some(&signature),
                            body.as_bytes(),
                        )
                        .await
                }
            }
        }
    };
    let writes_before = link.persistence.save_count();
    for n in 0..100 {
        assert_eq!(send(&format!("{{\"n\":{n}}}"), &format!("sha256={}", "0".repeat(64))).await, 401);
    }
    let writes = link.persistence.save_count() - writes_before;
    assert!(
        writes <= aiden_schedule::link_trigger::REFUSED_LINK_CALLS_PER_MINUTE,
        "only the first refusals are logged ({writes} writes)"
    );
    let body = "{\"action\":\"opened\"}";
    let expected = hmac_sha256_hex(secret.as_bytes(), body.as_bytes());
    assert_eq!(send(body, &format!("sha256={expected}")).await, 202, "the real sender isn't put on 429");
    link.triggers.idle().await;
    assert_eq!(link.event_count(), 1);
    assert_eq!(
        link_state_log(&link).await,
        vec![
            ("ran".to_owned(), 0),
            ("bad_signature".to_owned(), (aiden_schedule::link_trigger::REFUSED_LINK_CALLS_PER_MINUTE - 1) as u32),
        ]
    );
    link.triggers.stop();
}

fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut k_pad = [0u8; BLOCK];
    if key.len() > BLOCK {
        k_pad[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k_pad[i];
        opad[i] ^= k_pad[i];
    }
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// ts: a link call nested too deeply to read is refused as invalid instead of failing the request
#[tokio::test]
async fn a_link_call_nested_too_deeply_to_read_is_refused_as_invalid() {
    let link = LinkHarness::new(
        ScheduledTaskTrigger::Webhook {
            gap_minutes: 10,
            signature_header: None,
            filters: Some(vec![ScheduledTaskLinkFilter { path: "a".into(), equals: "1".into() }]),
            dedupe_path: Some("a".into()),
            include_fields: None,
        },
        Vec::new(),
        0,
    )
    .await;
    link.set_up().await;
    let depth = 100_000;
    let deep = format!("{{\"a\":{}{}}}", "[".repeat(depth), "]".repeat(depth));
    assert_eq!(link.call_raw(&deep, "application/json").await, 400);
    let past = format!("{{\"a\":{}{}}}", "[".repeat(33), "]".repeat(33));
    assert_eq!(link.call_raw(&past, "application/json").await, 400, "just past the 32-level limit");
    assert_eq!(link.call(&json!({"a": "1"})).await, 202, "the link keeps working");
    assert_eq!(link.event_count(), 1);
    assert_eq!(link_state_log(&link).await, vec![("ran".to_owned(), 0), ("invalid".to_owned(), 1)]);
    link.triggers.stop();
}

/// ts: a drop's log line is written once even when new calls push it out of the recent calls before the retry
#[tokio::test]
async fn a_drops_log_line_is_written_once_even_when_new_calls_push_it_out_before_the_retry() {
    let link = LinkHarness::new(webhook_trigger(1), (0..10).map(|_| LinkRun::Skipped("chat_busy")).collect(), 0).await;
    link.set_up().await;
    let written = Arc::new(AtomicUsize::new(0));
    let rejected = Arc::new(AtomicUsize::new(0));
    let (written_hook, rejected_hook) = (Arc::clone(&written), Arc::clone(&rejected));
    link.persistence.set_hook(Some(Box::new(move |raw, before, draft| {
        let before_dropped = link_dropped_rows(before);
        let draft_dropped = link_dropped_rows(draft);
        *raw = draft.clone();
        if draft_dropped > before_dropped {
            written_hook.fetch_add(draft_dropped - before_dropped, Ordering::SeqCst);
        }
        if rejected_hook.load(Ordering::SeqCst) == 0 && draft_dropped > before_dropped {
            rejected_hook.store(1, Ordering::SeqCst);
            return Err("EIO: the folder could not be synced".into());
        }
        Ok(())
    })));
    assert_eq!(link.call(&json!({"n": 0})).await, 202);
    for _ in 0..12 {
        if link.event_count() >= 7 {
            break;
        }
        link.advance(60_000);
        link.fire_timers().await;
    }
    assert_eq!(rejected.load(Ordering::SeqCst), 1, "the log line's write landed and was reported failed");
    assert_eq!(
        link_book(&link.persistence.snapshot())
            .get("dropNotices")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len),
        1,
        "the notice waits to be tried again"
    );
    // 60 more calls before the retry: the recent calls roll over and the dropped line scrolls out.
    for n in 1..=60 {
        assert_eq!(link.call(&json!({"n": n})).await, 202);
    }
    link.triggers.idle().await;
    assert_eq!(
        link_dropped_rows(&link.persistence.snapshot()),
        0,
        "the dropped line is no longer among the recent calls"
    );

    link.advance(60_000);
    link.fire_timers().await;
    assert_eq!(written.load(Ordering::SeqCst), 1, "exactly one dropped line was ever written");
    assert_eq!(link.deps.notices.lock().unwrap().len(), 1, "and one card");
    let book = link.persistence.snapshot();
    assert!(link_book(&book).get("dropNotices").is_none_or(|notices| notices.is_null()), "the notice is cleared");
    assert!(link_book(&book).get("appliedLogKeys").is_none_or(|keys| keys.is_null()), "and its key goes with it");
    let state = link.store.link_state("task-1").await.unwrap();
    let shown = serde_json::to_string(&state.log).unwrap();
    assert!(!shown.contains("retries:log"), "the key is never shown: {shown}");
    link.triggers.stop();
}

/// ts: calls to a known link over its 60 a minute, or to a link whose task is off, never write the file
#[tokio::test]
async fn calls_to_a_known_link_over_its_60_a_minute_or_to_an_off_task_never_write_the_file() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    for n in 0..60 {
        assert_eq!(link.call(&json!({"n": n})).await, 202);
    }
    let after_accepted = link.persistence.save_count();
    for n in 0..20 {
        assert_eq!(link.call(&json!({"over": n})).await, 429);
    }
    assert_eq!(
        link.persistence.save_count(),
        after_accepted,
        "a call over the limit is refused before anything is written"
    );

    // A leaked token of a task that is off: 404, counted against the same 60, no writes.
    link.advance(60_000 + 1);
    link.deps.tasks.lock().unwrap()[0].enabled = false;
    let before = link.persistence.save_count();
    for n in 0..60 {
        assert_eq!(link.call(&json!({"n": n})).await, 404);
    }
    assert_eq!(link.call(&json!({"n": 60})).await, 429, "an off task's link still has a limit");
    assert_eq!(link.persistence.save_count(), before, "nothing is written for a task that is off");
    link.triggers.stop();
}

/// ts: changing a link task to a schedule or removing it releases its secret, and a new signature header asks for a new link
#[tokio::test]
async fn changing_a_link_task_to_a_schedule_releases_its_secret_and_a_new_signature_header_asks_for_a_new_link() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    {
        let mut tasks = link.deps.tasks.lock().unwrap();
        tasks[0].trigger = Some(ScheduledTaskTrigger::Webhook {
            gap_minutes: 10,
            signature_header: Some("x-signature-256".into()),
            filters: None,
            dedupe_path: None,
            include_fields: None,
        });
        tasks[0].updated_at = 2;
    }
    assert!(
        !link.store.link_state("task-1").await.unwrap().needs_new_link,
        "nothing changes until the bookkeeping catches up"
    );
    link.triggers.rearm().await;
    assert!(link.store.link_state("task-1").await.unwrap().needs_new_link);
    assert!(link.store.set_token_hash("task-1", Some(hash_task_link_token(&"R".repeat(43)))).await);
    assert!(!link.store.link_state("task-1").await.unwrap().needs_new_link, "rotating clears it");
    assert!(link.deps.released.lock().unwrap().is_empty());
    {
        let mut tasks = link.deps.tasks.lock().unwrap();
        tasks[0].trigger = Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "https://example.com/".into() },
            every_minutes: 15,
            every_seconds: None,
            agent_proposed: None,
        });
        tasks[0].updated_at = 3;
    }
    link.triggers.rearm().await;
    assert_eq!(*link.deps.released.lock().unwrap(), vec!["task-1".to_string()]);
    link.deps.tasks.lock().unwrap().clear();
    link.triggers.rearm().await;
    assert_eq!(*link.deps.released.lock().unwrap(), vec!["task-1".to_string()], "a URL watch leaves nothing behind");
    link.triggers.stop();
}

/// ts: with every remembered log key still pending, a new keyed line is refused rather than forgetting one
#[tokio::test]
async fn with_every_remembered_log_key_pending_a_new_keyed_line_is_refused_rather_than_forgetting_one() {
    let link = LinkHarness::new(webhook_trigger(1), Vec::new(), 0).await;
    link.set_up().await;
    let entry = TaskLinkLogEntry {
        at: 1,
        outcome: "dropped".into(),
        preview: "Held calls dropped: they couldn't be delivered.".into(),
        repeats: None,
    };
    for n in 0..32 {
        link.store
            .append_log(
                "task-1",
                entry.clone(),
                AppendLogOptions { coalesce: false, key: Some(format!("event-{n}:retries:log")) },
            )
            .await
            .unwrap();
    }
    let error = link
        .store
        .append_log(
            "task-1",
            entry.clone(),
            AppendLogOptions { coalesce: false, key: Some("event-32:retries:log".into()) },
        )
        .await
        .unwrap_err();
    assert!(error.contains("tried again later"), "{error}");
    link.store
        .append_log(
            "task-1",
            entry.clone(),
            AppendLogOptions { coalesce: false, key: Some("event-0:retries:log".into()) },
        )
        .await
        .unwrap();
    let log = link.store.link_state("task-1").await.unwrap().log;
    assert_eq!(log.len(), 32, "a key already remembered adds nothing, and the refused one added nothing");
    link.triggers.stop();
}

/// ts: link webhook 415, 413, 400, and 401 refusals release only their own slot, while disabled 404 retains and 429 stays pre-slot
#[tokio::test]
async fn link_webhook_refusals_release_only_their_own_slot_while_disabled_404_retains_and_429_stays_pre_slot() {
    // 1. 415 on admit releases its slot, short-circuits past 30 refusals and leaves all 60 valid slots free.
    {
        let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
        link.set_up().await;
        for _ in 0..(aiden_schedule::link_trigger::REFUSED_LINK_CALLS_PER_MINUTE + 40) {
            assert_eq!(link.triggers.admit(&link.token, Some("application/xml")).await, LinkAdmission::Status(415));
        }
        for n in 0..60 {
            assert_eq!(link.call(&json!({"n": n})).await, 202);
        }
        assert_eq!(link.call(&json!({"over": 1})).await, 429, "all 60 slots were still available after 70 415s");
        link.triggers.stop();
    }

    // 2. 413 via tooLarge and deliver, plus 415 via deliver, release only their own slot; foreign admission ids never free another call's slot.
    {
        let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
        link.set_up().await;
        for _ in 0..70 {
            let LinkAdmission::Accepted { admission, .. } =
                link.triggers.admit(&link.token, Some("application/json")).await
            else {
                panic!("a known link is admitted");
            };
            assert_eq!(link.triggers.too_large(&link.token, Some(&admission)).await, 413);
        }
        let oversized = vec![0u8; 256 * 1024 + 1];
        for _ in 0..5 {
            let LinkAdmission::Accepted { admission, .. } =
                link.triggers.admit(&link.token, Some("application/json")).await
            else {
                panic!("a known link is admitted");
            };
            assert_eq!(
                link.triggers.deliver(&link.token, Some(&admission), Some("application/json"), None, &oversized).await,
                413
            );
        }
        for _ in 0..5 {
            let LinkAdmission::Accepted { admission, .. } =
                link.triggers.admit(&link.token, Some("application/json")).await
            else {
                panic!("a known link is admitted");
            };
            assert_eq!(
                link.triggers.deliver(&link.token, Some(&admission), Some("application/xml"), None, b"<x/>").await,
                415
            );
        }
        // Use all 60 valid slots, and verify a bogus/reused admission id on tooLarge cannot free one.
        for n in 0..60 {
            assert_eq!(link.call(&json!({"n": n})).await, 202);
        }
        assert_eq!(link.triggers.too_large(&link.token, Some("bogus-slot")).await, 413);
        assert_eq!(link.call(&json!({"over": 1})).await, 429, "60 slots remain full after unrelated tooLarge");
        link.triggers.stop();
    }

    // 3. >60 invalid-JSON (400) calls release all slots, leaving all 60 valid calls available.
    {
        let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
        link.set_up().await;
        for _ in 0..70 {
            assert_eq!(link.call_raw("{not json", "application/json").await, 400);
        }
        for n in 0..60 {
            assert_eq!(link.call(&json!({"n": n})).await, 202);
        }
        assert_eq!(link.call(&json!({"over": 1})).await, 429);
        link.triggers.stop();
    }

    // 4. 429 refusals are pre-slot: mid-minute 429s never occupy slots after the original 60 age out.
    {
        let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
        link.set_up().await;
        for n in 0..60 {
            assert_eq!(link.call(&json!({"n": n})).await, 202);
        }
        link.advance(30_000);
        for n in 0..20 {
            assert_eq!(link.call(&json!({"mid": n})).await, 429);
        }
        link.advance(30_001);
        for n in 0..60 {
            assert_eq!(link.call(&json!({"fresh": n})).await, 202);
        }
        assert_eq!(link.call(&json!({"over": 1})).await, 429);
        link.triggers.stop();
    }

    // 5. A disabled task's known token retains its slot and returns 404 (then 429) even with an unsupported content type.
    {
        let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
        link.set_up().await;
        link.deps.tasks.lock().unwrap()[0].enabled = false;
        for _ in 0..60 {
            assert_eq!(link.triggers.admit(&link.token, Some("application/xml")).await, LinkAdmission::Status(404));
        }
        assert_eq!(link.triggers.admit(&link.token, Some("application/xml")).await, LinkAdmission::Status(429));
        link.triggers.stop();
    }
}

/// rust-only: the caller's 202 never waits for the run it started (TS `track(start(...))`)
#[tokio::test]
async fn a_link_call_is_answered_while_its_run_is_still_going() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    let (finish, gate) = oneshot::channel();
    *link.deps.gate.lock().unwrap() = Some(gate);
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        link.triggers.deliver(&link.token, None, Some("application/json"), None, b"{\"n\":1}"),
    )
    .await
    .expect("the call is answered before the run ends");
    assert_eq!(status, 202);
    assert_eq!(link_state_log(&link).await, vec![("ran".to_owned(), 0)]);
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(link.event_count(), 1, "the run started");
    assert_eq!(link.store.list("task-1").await.unwrap().running.len(), 1, "and its receipt waits for it");
    finish.send(()).unwrap();
    link.triggers.idle().await;
    assert!(link.store.list("task-1").await.unwrap().running.is_empty());
    link.triggers.stop();
}

/// rust-only: turning scheduled tasks off closes every link (`active: !stopped && isActive()`)
#[tokio::test]
async fn a_link_answers_404_while_scheduled_tasks_are_off() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    link.deps.off.store(true, Ordering::SeqCst);
    let json = Some("application/json");
    assert_eq!(link.triggers.admit(&link.token, json).await, LinkAdmission::Status(404));
    assert_eq!(link.triggers.deliver(&link.token, None, json, None, b"{}").await, 404);
    assert_eq!(link.triggers.too_large(&link.token, None).await, 404);
    link.deps.off.store(false, Ordering::SeqCst);
    assert_eq!(link.call(&json!({"n": 1})).await, 202);
    link.triggers.stop();
}

/// rust-only: credential words are withheld in any letter case, from the model and from the log
#[tokio::test]
async fn a_link_withholds_credentials_in_any_letter_case() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    let body = "Password: hunter2\nAUTHORIZATION: Bearer abc.def-1\nsent bearer zzz999 to HTTPS://me:pw@example.com/x";
    assert_eq!(link.call_raw(body, "text/plain").await, 202);
    let payload = link.deps.events.lock().unwrap()[0].event.payload.clone();
    let preview = link.triggers.store().link_state("task-1").await.unwrap().log[0].preview.clone();
    for text in [&payload, &preview] {
        for secret in ["hunter2", "abc.def-1", "zzz999", "me:pw"] {
            assert!(!text.contains(secret), "{secret} reached {text}");
        }
        assert!(text.contains("@example.com/x"), "{text}");
    }
    link.triggers.stop();
}

/// rust-only: a hostile body ends in a withheld text, never in an endless match
#[test]
fn redaction_of_a_hostile_body_finishes_and_fails_closed() {
    let spaces = format!("token{}x password=hunter2", " ".repeat(200_000));
    let clock = aiden_core::SystemClock::new();
    let started = aiden_core::Clock::monotonic(&clock);
    let shown = aiden_schedule::link_trigger::redact_credential_text(&spaces);
    assert!(!shown.contains("hunter2"));
    let took = aiden_core::Clock::monotonic(&clock).saturating_sub(started);
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
}

/// rust-only: a signature header with characters wider than a byte is a bad signature, not a panic
#[test]
fn a_signature_header_that_is_not_ascii_is_refused() {
    for header in ["sha256é=00", "éééé", "sha25é", ""] {
        assert!(!verify_webhook_hmac_sha256("secret", b"hello", header), "{header}");
    }
}

/// rust-only: a body that starts with a byte order mark is still JSON, as `TextDecoder` reads it
#[tokio::test]
async fn a_json_call_with_a_byte_order_mark_is_accepted() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    assert_eq!(link.call_raw("\u{FEFF}{\"n\":1}", "application/json").await, 202);
    assert_eq!(link.deps.events.lock().unwrap()[0].event.payload, "{\n  \"n\": 1\n}");
    link.triggers.stop();
}

/// rust-only: filters read paths and numbers as JavaScript does
#[test]
fn link_filters_read_paths_and_numbers_like_javascript() {
    let body: serde_json::Value = serde_json::from_str(r#"{"n":1.0,"half":0.5,"list":["a","b"],"none":null}"#).unwrap();
    let matches = |path: &str, equals: &str| {
        webhook_matches_filters(&body, &[ScheduledTaskLinkFilter { path: path.into(), equals: equals.into() }])
    };
    assert!(matches("n", "1"));
    assert!(matches("half", "0.5"));
    assert!(matches("list.1", "b"));
    assert!(matches("list.length", "2"));
    assert!(matches("list", r#"["a","b"]"#));
    assert!(matches("none", "null"));
    assert!(matches("missing", ""), "a field that isn't there reads as empty text");
    assert!(!matches("list.01", "b"), "only a canonical index names an item");
}

/// rust-only: a call the book can't save is answered 500, never a 202 that lost it
#[tokio::test]
async fn a_link_call_that_cannot_be_saved_is_not_accepted() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    link.persistence.set_hook(Some(Box::new(|_, _, _| Err("ENOSPC: no space left on device".into()))));
    assert_eq!(link.call(&json!({"n": 1})).await, 500);
    assert_eq!(link.event_count(), 0, "nothing runs without its saved receipt");
    link.persistence.set_hook(None);
    assert_eq!(link.call(&json!({"n": 1})).await, 202, "the sender's retry gets through");
    assert_eq!(link.event_count(), 1);
    link.triggers.stop();
}

/// rust-only: a busy link reaches the task list at most once every 2 seconds, and about its latest call
#[tokio::test]
async fn a_busy_link_tells_the_task_list_at_most_every_two_seconds() {
    let link = LinkHarness::new(webhook_trigger(10), Vec::new(), 0).await;
    link.set_up().await;
    let before = link.deps.changed.load(Ordering::SeqCst);
    for n in 0..20 {
        assert_eq!(link.call(&json!({"n": n})).await, 202);
    }
    assert_eq!(link.deps.changed.load(Ordering::SeqCst) - before, 1, "the first call is told at once");
    link.advance(2_000);
    link.fire_timers().await;
    assert_eq!(link.deps.changed.load(Ordering::SeqCst) - before, 2, "the other 19 share one later update");
    link.triggers.stop();
}

// ── The loopback listener (`POST /hooks/tasks/<token>` in `aiden-remote-router.ts`) ─────────

/// Sends raw bytes to the listener and reads its whole answer.
async fn send_raw(listener: &LinkListener, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(listener.base().trim_start_matches("http://")).await.unwrap();
    // A refused call may be answered before all of it is sent.
    drop(stream.write_all(request).await);
    let mut answer = Vec::new();
    drop(stream.read_to_end(&mut answer).await);
    String::from_utf8(answer).unwrap()
}

fn status_of(answer: &str) -> &str {
    answer.split(' ').nth(1).unwrap_or(answer)
}

/// The headers of a JSON call to the link, with its blank line.
fn link_head(link: &LinkHarness, more: &str) -> String {
    format!(
        "POST /hooks/tasks/{} HTTP/1.1\r\nhost: localhost\r\ncontent-type: application/json\r\n{more}\r\n",
        link.token
    )
}

/// rust-only: the listener answers the router's way for a wrong path, method or query, and reads
/// a body sent by length or in chunks to exactly its end
#[tokio::test]
async fn the_link_listener_routes_calls_and_reads_exactly_the_body() {
    let tmp = TempDir::new().unwrap();
    let link = LinkHarness::new(webhook_trigger(0), Vec::new(), 0).await;
    link.set_up().await;
    let listener = LinkListener::open(tmp.path(), link.triggers.clone()).await.unwrap();

    let token = &link.token;
    for (request, status) in [
        (format!("GET /hooks/tasks/{token} HTTP/1.1\r\n\r\n"), "405"),
        ("POST /hooks/tasks/short HTTP/1.1\r\n\r\n".to_owned(), "404"),
        (format!("POST /hooks/tasks/{token}/more HTTP/1.1\r\n\r\n"), "404"),
        (format!("POST /hooks/tasks/{} HTTP/1.1\r\n\r\n", "U".repeat(43)), "404"),
        (format!("POST /hooks/tasks/{token}?a=1 HTTP/1.1\r\n\r\n"), "400"),
        (format!("POST /hooks/tasks/{token} HTTP/1.1\r\ncontent-type: text/html\r\n\r\n"), "415"),
        (link_head(&link, "content-length: nope\r\n"), "400"),
        (link_head(&link, "content-length: 2\r\ntransfer-encoding: chunked\r\n"), "400"),
        ("not http at all\r\n\r\n".to_owned(), "400"),
        (format!("POST / HTTP/1.1\r\nx: {}\r\n\r\n", "a".repeat(20_000)), "431"),
    ] {
        let answer = send_raw(&listener, request.as_bytes()).await;
        assert_eq!(status_of(&answer), status, "{request:.80} -> {answer}");
    }
    assert_eq!(link.event_count(), 0);

    // Bytes after the promised length are not part of the call.
    let answer =
        send_raw(&listener, (link_head(&link, "content-length: 7\r\n") + "{\"n\":1}{\"n\":9}").as_bytes()).await;
    assert!(
        answer.starts_with("HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\ncache-control: no-store\r\n"),
        "{answer}"
    );
    link.triggers.idle().await;
    assert_eq!(link.deps.events.lock().unwrap()[0].event.payload, "{\n  \"n\": 1\n}");

    link.advance(10 * 60_000);
    let chunked =
        link_head(&link, "Transfer-Encoding: chunked\r\n") + "3;x=y\r\n{\"n\r\n4\r\n\":2}\r\n0\r\nx-trailer: 1\r\n\r\n";
    assert_eq!(status_of(&send_raw(&listener, chunked.as_bytes()).await), "202");
    link.triggers.idle().await;
    assert_eq!(link.deps.events.lock().unwrap()[1].event.payload, "{\n  \"n\": 2\n}");
    link.triggers.stop();
}

/// rust-only: the 256 KB limit counts the bytes that arrive, so a chunked call can't pass it
#[tokio::test]
async fn the_link_listener_refuses_more_than_256_kb_however_it_is_sent() {
    let tmp = TempDir::new().unwrap();
    let link = LinkHarness::new(webhook_trigger(0), Vec::new(), 0).await;
    link.set_up().await;
    let listener = LinkListener::open(tmp.path(), link.triggers.clone()).await.unwrap();

    let promised = link_head(&link, "content-length: 262145\r\n");
    assert_eq!(status_of(&send_raw(&listener, promised.as_bytes()).await), "413", "refused on its promise alone");

    let mut chunked = link_head(&link, "transfer-encoding: chunked\r\n").into_bytes();
    for _ in 0..5 {
        chunked.extend_from_slice(b"10000\r\n");
        chunked.extend(std::iter::repeat_n(b' ', 0x1_0000));
        chunked.extend_from_slice(b"\r\n");
    }
    assert_eq!(status_of(&send_raw(&listener, &chunked).await), "413", "the fifth 64 KB chunk is over");
    assert_eq!(link.event_count(), 0);

    let exact = link_head(&link, "content-length: 262144\r\n") + "{\"n\":1}" + &" ".repeat(262_144 - 7);
    assert_eq!(status_of(&send_raw(&listener, exact.as_bytes()).await), "202", "exactly 256 KB is allowed");
    link.triggers.stop();
}

/// rust-only: a call is admitted before its body is asked for, and only an admitted one is told
/// to go on
#[tokio::test]
async fn the_link_listener_asks_for_a_body_only_after_the_link_is_admitted() {
    let tmp = TempDir::new().unwrap();
    let link = LinkHarness::new(webhook_trigger(0), Vec::new(), 0).await;
    link.set_up().await;
    let listener = LinkListener::open(tmp.path(), link.triggers.clone()).await.unwrap();
    let more = "content-length: 7\r\nexpect: 100-continue\r\n";

    let unknown = link_head(&link, more).replace(&link.token, &"U".repeat(43));
    assert!(send_raw(&listener, unknown.as_bytes()).await.starts_with("HTTP/1.1 404 "), "no body was asked for");

    let mut stream = TcpStream::connect(listener.base().trim_start_matches("http://")).await.unwrap();
    stream.write_all(link_head(&link, more).as_bytes()).await.unwrap();
    let mut go_on = [0u8; 25];
    stream.read_exact(&mut go_on).await.unwrap();
    assert_eq!(&go_on, b"HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(b"{\"n\":1}").await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert_eq!(status_of(&answer), "202");
    link.triggers.stop();
}

/// rust-only: a link keeps its address across restarts, and stopping frees the port and ends the
/// calls still open
#[tokio::test]
async fn the_link_listener_keeps_its_port_and_stops_cleanly() {
    let tmp = TempDir::new().unwrap();
    let link = LinkHarness::new(webhook_trigger(0), Vec::new(), 0).await;
    link.set_up().await;
    let listener = LinkListener::open(tmp.path(), link.triggers.clone()).await.unwrap();
    let base = listener.base();
    assert!(base.starts_with("http://127.0.0.1:"), "loopback only: {base}");
    let address = base.trim_start_matches("http://").to_owned();

    let mut open = TcpStream::connect(&address).await.unwrap();
    open.write_all(b"POST /hooks").await.unwrap();
    // Answered, so the listener has taken the open call too.
    assert_eq!(status_of(&send_raw(&listener, b"GET / HTTP/1.1\r\n\r\n").await), "404");
    listener.stop();
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), open.read_to_end(&mut rest)).await;
    assert!(ended.is_ok(), "the open call ends");
    assert!(rest.is_empty());

    let mut again = None;
    for _ in 0..100 {
        if TcpStream::connect(&address).await.is_err() {
            again = Some(LinkListener::open(tmp.path(), link.triggers.clone()).await.unwrap());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let again = again.expect("the port is free after stop");
    assert_eq!(again.base(), base, "the links made before still name this computer's listener");

    // Another program holds the port: links get a new one, which is kept from then on.
    let other = LinkListener::open(tmp.path(), link.triggers.clone()).await.unwrap();
    assert_ne!(other.base(), base);
    link.triggers.stop();
}
