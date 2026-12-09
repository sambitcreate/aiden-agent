//! port-of: main/services/scheduled-task-triggers.test.ts
//!
//! Covers URL/script watches, agent-proposed public-only checks, baseline/diff/3-failure
//! pause, capped 8 KiB script state, bound script replacement pause, 4-concurrent-run cap,
//! the persisted trigger book (`scheduled-task-triggers.json`: fingerprint/revision, held
//! events, running receipts, the 5-minute gap and 48-a-day limits across restarts), and the
//! connected-app trigger module (Find sources, save/bind, drift and revocation).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_schedule::connector_trigger::{
    BotConnectorWatchError, ConnectorDiscovery, ConnectorRead, ConnectorSaveHost, ConnectorWatchBaseline,
    ConnectorWatchBinding, ConnectorWatchConnection, ConnectorWatchItem, ConnectorWatchToolAuthority,
    TaskConnectorPorts, TaskConnectorSource, TaskConnectorTriggers, connector_trigger_for_save, save_connector_task,
};
use aiden_schedule::script::{ScriptLookupInput, assert_scheduled_script_binding, bind_scheduled_script};
use aiden_schedule::tool::{ToolMcpServer, ToolMcpServerDetails};
use aiden_schedule::trigger::{
    ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels, ScheduledTaskLinkFilter, ScheduledTaskTrigger,
    ScheduledTaskWatchSource,
};
use aiden_schedule::trigger_book::{
    EventReceipt, MemoryTriggerBookPersistence, Mutation, ScheduledTaskTriggerStore, TriggerBookTasks,
};
use aiden_schedule::triggers_runtime::{
    MAX_CONCURRENT_TRIGGER_RUNS, ResolvedWatchScript, ScheduledTaskTriggers, TriggerEvent, TriggerRuntimeDeps,
    WATCH_STATE_MAX_BYTES, WatchCheckOutcome, WatchFetchOutcome, hash_task_link_token, verify_webhook_hmac_sha256,
    webhook_matches_filters,
};
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission,
};
use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;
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

/// ts: a watch Aiden proposed checks only public addresses; one the person set up checks as before
#[tokio::test]
async fn a_watch_aiden_proposed_checks_only_public_addresses() {
    let tmp = TempDir::new().unwrap();
    let t1 = watch_task(
        "task-1",
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "https://example.com/status".into() },
            every_minutes: 15,
            agent_proposed: None,
        },
    );
    let t2 = watch_task(
        "task-2",
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "https://status.example.com/".into() },
            every_minutes: 15,
            agent_proposed: Some(true),
        },
    );
    let deps = Arc::new(MockTriggerDeps::new(
        vec![t1, t2],
        vec![WatchFetchOutcome::Ok(Vec::new()), WatchFetchOutcome::Ok(Vec::new())],
        tmp.path().to_path_buf(),
    ));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    triggers.check_now("task-1").await;
    triggers.check_now("task-2").await;
    let flags: Vec<bool> = deps.fetched.lock().unwrap().iter().map(|(_, p)| *p).collect();
    assert_eq!(flags, vec![false, true]);
}

/// rust-only: a watch Aiden proposed that names a private address pauses at once without a fetch.
#[tokio::test]
async fn an_agent_proposed_private_watch_pauses_without_fetching() {
    let tmp = TempDir::new().unwrap();
    let task = watch_task(
        "task-3",
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "http://127.0.0.1:8080/internal".into() },
            every_minutes: 15,
            agent_proposed: Some(true),
        },
    );
    let deps = Arc::new(MockTriggerDeps::new(vec![task], vec![], tmp.path().to_path_buf()));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    assert_eq!(triggers.check_now("task-3").await, WatchCheckOutcome::Paused);
    assert!(deps.fetched.lock().unwrap().is_empty());
    assert!(!deps.tasks.lock().unwrap()[0].enabled);
}

/// ts: a watched page that changes runs the task once with what changed
#[tokio::test]
async fn watched_page_that_changes_runs_task_once_with_before_and_after() {
    let tmp = TempDir::new().unwrap();
    let t = watch_task(
        "task-1",
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "https://example.com/status".into() },
            every_minutes: 15,
            agent_proposed: None,
        },
    );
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);
    assert!(deps.events.lock().unwrap().is_empty());
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::NoChange);
    assert!(deps.events.lock().unwrap().is_empty());
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);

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
            agent_proposed: None,
        },
    );
    t.permission = ScheduledTaskPermission::Full;
    let deps = Arc::new(MockTriggerDeps::new(vec![t], vec![], tmp.path().to_path_buf()));
    let triggers = ScheduledTaskTriggers::new(deps.clone());

    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::NoChange);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::NoChange);
    assert!(deps.events.lock().unwrap().is_empty());
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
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

    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap()[0].1.payload, "from-global");
    assert!(!marker.exists());

    std::fs::rename(&global_script, home.join(".aiden/scripts/check.sh.old")).unwrap();
    std::fs::write(&global_script, format!("#!/bin/bash\ntouch '{}'\necho replaced\n", marker.display())).unwrap();
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Paused);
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
    watch_task(
        id,
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "https://example.com/status".into() },
            every_minutes: 5,
            agent_proposed: None,
        },
    )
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 1, "the first change runs");

    deps.clock.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
    deps.clock.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);
    for _ in 0..48 {
        assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
        deps.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    }
    assert_eq!(deps.events.lock().unwrap().len(), 48);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
    assert_eq!(deps.events.lock().unwrap().len(), 48, "the 49th change of the day doesn't run");
    assert!(deps.timers.lock().unwrap().is_empty(), "nothing is held at the limit");
    // The next day counts again.
    deps.clock.store(1_799_971_200_000 + 86_400_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);
    deps.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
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
    assert_eq!(second.check_now("task-1").await, WatchCheckOutcome::Baseline);
    second_deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(second.check_now("task-1").await, WatchCheckOutcome::Changed);
    second_deps.clock.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(second.check_now("task-1").await, WatchCheckOutcome::Changed);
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Error);
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Error);
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Paused);

    assert!(!deps.tasks.lock().unwrap()[0].enabled, "the task itself is turned off");
    assert_eq!(
        *deps.cards.lock().unwrap(),
        vec![("task-1".to_string(), "Aiden couldn't reach example.com.".to_string(), true)]
    );
    assert!(deps.events.lock().unwrap().is_empty());
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Skipped, "a paused task isn't checked");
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);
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
        triggers.check_now("task-1").await,
        WatchCheckOutcome::Skipped,
        "nothing is checked before a source is bound"
    );
    assert_eq!(ports.reads.load(Ordering::SeqCst), 0);

    bind_mail(&deps, &triggers, &connector).await;
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);
    assert!(deps.events.lock().unwrap().is_empty(), "the first check only records what's there");

    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    ports.advance(15 * 60_000);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::NoChange);
    ports.push_message();
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    ports.advance(15 * 60_000);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Changed);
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Baseline);

    ports.set_server(Some(imcp_server("/tmp/other-imcp")));
    deps.clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    ports.advance(15 * 60_000);
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Error);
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Paused);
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
    assert_eq!(triggers.check_now("task-1").await, WatchCheckOutcome::Skipped);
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
