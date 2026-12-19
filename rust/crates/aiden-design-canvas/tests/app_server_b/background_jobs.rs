//! port-of: main/services/follow-through/background-jobs.test.ts
//!
//! The design-mode half: a dev server design mode runs for a workspace, owned by no chat. TS keeps
//! both kinds in one registry; here design jobs have their own ([`RealBackgroundJobs`]) and share
//! only `running.json` with the chat's [`BackgroundJobs`], so the cases that say the two never meet
//! run both registries on one profile. The chat cases are in `aiden-chat-orchestration`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::background_jobs::{
    AdoptInput, BackgroundJobView, BackgroundJobs, JobEndReason, JobLimits, JobState, StartJobInput,
};
use aiden_chat_orchestration::follow_through::BACKGROUND_JOB_MARKER;
use aiden_design_canvas::app_server_a::listening_ports::ProcessRow;
use aiden_design_canvas::app_server_b::launch_support::JobSockets;
use aiden_design_canvas::app_server_b::real_runtime::{
    DesignAppJobs, DesignJobState, DesignJobView, MAX_RUNNING_DESIGN_JOBS, RealBackgroundJobs,
    RealBackgroundJobsOptions, StartDesignJobError, StartDesignJobInput,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::process::Command;

const FOREVER: &str = "setInterval(() => {}, 1000);";

async fn capture(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().await.unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

async fn alive(pid: u32) -> bool {
    let stat = capture("ps", &["-o", "stat=", "-p", &pid.to_string()]).await;
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

async fn await_gone(pid: u32, what: &str) {
    for _ in 0..200 {
        if !alive(pid).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("Timed out waiting for {what}");
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("Timed out waiting for {what}");
}

async fn await_number(file: &Path, what: &str) -> u32 {
    let read = || std::fs::read_to_string(file).ok().and_then(|text| text.trim().parse().ok());
    eventually(what, || read().is_some()).await;
    read().unwrap()
}

/// Kills what a test left running, however it ends.
struct KillAtEnd(u32);

impl Drop for KillAtEnd {
    fn drop(&mut self) {
        std::process::Command::new("/bin/kill")
            .args(["-KILL", &self.0.to_string()])
            .stderr(Stdio::null())
            .status()
            .ok();
    }
}

struct Harness {
    dir: TempDir,
    node: String,
    env: BTreeMap<String, String>,
    design: RealBackgroundJobs,
    changes: Arc<Mutex<Vec<DesignJobView>>>,
}

impl Harness {
    async fn new() -> Self {
        Self::with(|_| {}, |jobs| jobs).await
    }

    async fn with(
        options: impl FnOnce(&mut RealBackgroundJobsOptions),
        configure: impl FnOnce(RealBackgroundJobs) -> RealBackgroundJobs,
    ) -> Self {
        let dir = TempDir::new().unwrap();
        let mut opts = RealBackgroundJobsOptions::in_app_data(dir.path());
        opts.stop_grace_ms = 500;
        options(&mut opts);
        let design = configure(RealBackgroundJobs::new(opts));
        let changes: Arc<Mutex<Vec<DesignJobView>>> = Arc::default();
        let sink = Arc::clone(&changes);
        drop(design.on_design_change(move |view| sink.lock().unwrap().push(view)));
        let env = capture("/usr/bin/env", &["-0"]).await;
        let env = env.split('\0').filter_map(|e| e.split_once('=')).map(|(k, v)| (k.to_owned(), v.to_owned()));
        let node = capture("node", &["-p", "process.execPath"]).await.trim().to_owned();
        Self { dir, node, env: env.collect(), design, changes }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn try_start(&self, file: &str, args: &[&str], app_root: &str) -> Result<DesignJobView, StartDesignJobError> {
        self.design.start_design(StartDesignJobInput {
            workspace_id: "ws-1".to_owned(),
            app_root: app_root.to_owned(),
            cwd: self.dir.path().to_string_lossy().into_owned(),
            file: file.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            display: "npm run dev".to_owned(),
            description: "Run the app".to_owned(),
            env: self.env.clone(),
        })
    }

    fn start_node(&self, script: &str) -> DesignJobView {
        self.try_start(&self.node, &["-e", script], ".").unwrap()
    }

    /// The chat's registry of the same profile.
    fn chat(&self) -> BackgroundJobs {
        BackgroundJobs::new(self.dir.path()).with_stop_grace(Duration::from_millis(500))
    }

    fn start_chat(&self, jobs: &BackgroundJobs, chat_id: &str, command: &str) -> Result<BackgroundJobView, String> {
        jobs.start(StartJobInput {
            chat_id,
            workspace_id: "ws-1",
            cwd: self.dir.path(),
            command,
            description: None,
            env: self.env.clone().into_iter().collect(),
            stop_when_chat_settles: false,
        })
        .map_err(|error| error.message)
    }

    fn state(&self, id: &str) -> Option<DesignJobState> {
        self.design.get_design(id).map(|view| view.state)
    }

    fn output_bytes(&self, id: &str) -> usize {
        self.design.get_design(id).map_or(0, |view| view.output_bytes)
    }

    async fn ended(&self, id: &str) {
        eventually("the job to end", || self.state(id) != Some(DesignJobState::Running)).await;
    }

    fn ledger(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.path("background-jobs/running.json")).unwrap_or_default();
        let doc: Value = serde_json::from_str(&text).unwrap_or_default();
        doc["jobs"].as_array().cloned().unwrap_or_default()
    }
}

/// ts: a design job runs its argv without a shell
#[tokio::test]
async fn a_design_job_runs_its_argv_without_a_shell() {
    let h = Harness::new().await;
    let print = "console.log(process.argv.slice(1).join('|'))";
    let job = h.try_start(&h.node, &["-e", print, "a b", "$(echo x)", ";"], ".").unwrap();
    assert_eq!(job.app_root, ".");
    assert_eq!(job.command, "npm run dev");
    h.ended(&job.id).await;
    assert_eq!(h.state(&job.id), Some(DesignJobState::Exited));
    assert_eq!(h.design.read_design_log(&job.id, 0, 4096).await.text, "a b|$(echo x)|;\n");
}

/// ts: a design job is invisible to every chat-keyed method
#[tokio::test]
async fn a_design_job_is_invisible_to_every_chat_keyed_method() {
    let h = Harness::new().await;
    let jobs = h.chat();
    let job = h.start_node(FOREVER);
    for chat_id in ["chat-1", "", "ws-1"] {
        let refused = |message: String| assert!(message.contains("no background job"), "{message}");
        assert_eq!(jobs.list(chat_id), []);
        assert_eq!(jobs.get(chat_id, &job.id), None);
        refused(jobs.read(chat_id, &job.id, 100).unwrap_err());
        refused(jobs.settle(chat_id, &job.id, Duration::ZERO).unwrap_err());
        refused(jobs.stop(chat_id, &job.id, JobEndReason::Agent).unwrap_err());
        assert_eq!(jobs.running_count(Some(chat_id)), 0);
        assert!(!jobs.has_settle_stoppable(chat_id));
        jobs.stop_chat(chat_id, JobEndReason::ChatDeleted, true);
        assert_eq!(jobs.stop_settled(chat_id), []);
    }
    assert_eq!(h.state(&job.id), Some(DesignJobState::Running), "a chat's stop leaves the design job running");
    let listed: Vec<String> = h.design.list_design("ws-1").into_iter().map(|view| view.id).collect();
    assert_eq!(listed, [job.id]);
    assert_eq!(h.design.list_design("ws-2"), []);
    h.design.shutdown().await;
}

/// ts: a design job never calls onEnded or onChange, from its end, a port scan or finished-job eviction, and calls onDesignChange
#[tokio::test]
async fn a_design_job_never_reaches_a_chat_and_calls_on_design_change() {
    let h = Harness::new().await;
    let told: Arc<Mutex<Vec<String>>> = Arc::default();
    let (ended, changed) = (Arc::clone(&told), Arc::clone(&told));
    let jobs = h
        .chat()
        .with_on_ended(Arc::new(move |job, _| ended.lock().unwrap().push(job.id.clone())))
        .with_port_lookup(Some(Arc::new(|_| vec![5173])));
    jobs.on_chat_change(Arc::new(move |chat_id| changed.lock().unwrap().push(chat_id.to_owned())));
    let server = h.start_node(FOREVER);
    jobs.refresh_ports();
    h.design.stop_design(&server.id).await;
    // More finished design jobs than are kept: the oldest are forgotten.
    let mut last = String::new();
    for index in 0..MAX_RUNNING_DESIGN_JOBS + 2 {
        last = h.start_node(&format!("process.exit({})", index % 2)).id;
        h.ended(&last).await;
    }
    assert_eq!(h.design.get_design(&server.id), None, "the oldest finished design job is forgotten");
    assert!(!h.path("logs").join(format!("{}.log", server.id)).exists(), "and its log with it");
    assert_eq!(*told.lock().unwrap(), Vec::<String>::new(), "no chat hears about a design job");
    let saw =
        |id: &str, state: DesignJobState| h.changes.lock().unwrap().iter().any(|v| v.id == id && v.state == state);
    assert!(saw(&server.id, DesignJobState::Running) && saw(&server.id, DesignJobState::Stopped));
    eventually("the last job's end to be told", || saw(&last, DesignJobState::Failed)).await;
}

/// ts: design jobs don't count toward a chat's 10 or Aiden's 20, and chat jobs don't count toward the design 8
#[tokio::test]
async fn design_jobs_and_chat_jobs_do_not_count_toward_each_others_limits() {
    let h = Harness::with(|_| {}, |jobs| jobs.with_max_running(2)).await;
    let jobs = h.chat().with_limits(JobLimits { running_per_chat: 2, running: 2, finished: 50 });
    h.try_start("sleep", &["30"], ".").unwrap();
    h.try_start("sleep", &["30"], ".").unwrap();
    h.start_chat(&jobs, "chat-1", "sleep 30").unwrap();
    h.start_chat(&jobs, "chat-1", "sleep 30").unwrap();
    let refused = h.start_chat(&jobs, "chat-2", "sleep 30").unwrap_err();
    assert!(refused.contains("Aiden already has 2 background jobs running"), "{refused}");
    assert!(matches!(h.try_start("sleep", &["30"], "."), Err(StartDesignJobError::JobLimit)));
    assert_eq!(jobs.running_count(None), 2);
    h.design.shutdown().await;
}

/// ts: a ninth running design job is refused with BackgroundJobLimitError
#[tokio::test]
async fn a_ninth_running_design_job_is_refused() {
    let h = Harness::new().await;
    for index in 0..MAX_RUNNING_DESIGN_JOBS {
        h.try_start("sleep", &["30"], &format!("apps/a{index}")).unwrap();
    }
    assert_eq!(MAX_RUNNING_DESIGN_JOBS, 8);
    assert!(matches!(h.try_start("sleep", &["30"], "."), Err(StartDesignJobError::JobLimit)));
    h.design.shutdown().await;
}

/// ts: stopWorkspace and shutdown stop design jobs, and running.json lists them for the next launch
#[tokio::test]
async fn stop_workspace_and_shutdown_stop_design_jobs_and_running_json_lists_them_for_the_next_launch() {
    let h = Harness::new().await;
    let first = h.start_node(FOREVER);
    assert!(h.ledger().iter().any(|entry| entry["id"] == json!(first.id) && entry["design"] == json!(true)));
    h.design.stop_workspace("ws-1").await.unwrap();
    assert_eq!(h.state(&first.id), Some(DesignJobState::Stopped));

    // A crash: the next launch reaps the design job the record lists.
    let crashed = h.start_node(FOREVER);
    eventually("the record to hold the design job's start time", || {
        h.ledger().iter().any(|entry| entry["id"] == json!(crashed.id) && entry["processStart"].is_string())
    })
    .await;
    let next = RealBackgroundJobs::new(RealBackgroundJobsOptions::in_app_data(h.dir.path()));
    let next = Arc::new(next);
    let reaping = Arc::clone(&next);
    assert_eq!(tokio::task::spawn_blocking(move || reaping.reap_previous_launch()).await.unwrap(), 1);
    await_gone(crashed.pid.unwrap(), "the left-over design job to end").await;

    let last = h.start_node(FOREVER);
    h.design.shutdown().await;
    assert_eq!(h.state(&last.id), Some(DesignJobState::Stopped));
}

/// ts: the next launch ends a design job's setsid escapee by its marker, even when the job's group is gone
#[tokio::test]
async fn the_next_launch_ends_a_design_jobs_setsid_escapee_by_its_marker_even_when_the_jobs_group_is_gone() {
    let h = Harness::new().await;
    // Its own group: nothing links it to the job's any more.
    let spawn = |marker: &str, script: &str| {
        let mut child = Command::new(&h.node)
            .args(["-e", script])
            .env(BACKGROUND_JOB_MARKER, marker)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let waited = tokio::spawn(async move { child.wait().await.ok() });
        (pid, KillAtEnd(pid), waited)
    };
    let (escapee, _end, _) = spawn("job_0000cccc", FOREVER);
    let (bystander, _end_too, _) = spawn("job_0000dddd", FOREVER);
    let (gone, _, waited) = spawn("job_0000eeee", "");
    waited.await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::create_dir_all(h.path("background-jobs")).unwrap();
    let entry = json!({ "version": 1, "jobs": [{ "id": "job_0000cccc", "pid": gone, "design": true }] });
    std::fs::write(h.path("background-jobs/running.json"), entry.to_string()).unwrap();
    h.design.reap_previous_launch();
    await_gone(escapee, "the escapee to end").await;
    assert!(alive(bystander).await, "another job's marked process is left alone");
}

/// ts: a design log rotates past its size and keeps running
#[tokio::test]
async fn a_design_log_rotates_past_its_size_and_keeps_running() {
    let h = Harness::with(|options| options.design_log_rotate_bytes = 4 * 1024, |jobs| jobs).await;
    let job = h.start_node(
        "let n = 0; const timer = setInterval(() => { process.stdout.write('x'.repeat(1023) + '\\n'); if (++n === 32) clearInterval(timer); }, 2); setInterval(() => {}, 1000);",
    );
    eventually("32 KiB of output", || h.output_bytes(&job.id) >= 32 * 1024).await;
    let view = h.design.get_design(&job.id).unwrap();
    assert_eq!(view.state, DesignJobState::Running);
    assert!(view.oldest_kept_byte > 0, "older output was let go");
    let logs = std::fs::read_dir(h.path("logs")).unwrap().flatten();
    assert!(logs.filter(|entry| entry.file_name().to_string_lossy().starts_with(&job.id)).count() <= 2);
    let read = h.design.read_design_log(&job.id, 0, 64 * 1024).await;
    assert_eq!(read.from, view.oldest_kept_byte, "a read from the start begins at the oldest kept byte");
    assert!(read.truncated);
    assert_eq!(read.next, view.output_bytes);
    h.design.shutdown().await;
}

/// ts: readDesignLog returns the bytes after a cursor and the next cursor
#[tokio::test]
async fn read_design_log_returns_the_bytes_after_a_cursor_and_the_next_cursor() {
    let h = Harness::new().await;
    let expected: String = (0..50).map(|index| format!("line {index} é\n")).collect();
    let job = h.start_node(&format!("process.stdout.write({})", json!(expected)));
    h.ended(&job.id).await;
    let first = h.design.read_design_log(&job.id, 0, 100).await;
    assert_eq!((first.from, first.next, first.truncated), (0, 100, false));
    let second = h.design.read_design_log(&job.id, first.next, 1 << 20).await;
    assert_eq!(second.from, 100);
    assert_eq!(format!("{}{}", first.text, second.text), expected, "two reads join with nothing lost");
    assert_eq!(second.next, expected.len());
    assert_eq!(first.end, expected.len(), "every read tells where the output ends");
    assert_eq!(h.design.read_design_log(&job.id, 1 << 20, 100).await.text, "");
    // An unknown job has no output at all (TS rejects; the caller here shows an empty log).
    let unknown = h.design.read_design_log("job_00000000", 0, 10).await;
    assert_eq!((unknown.text.as_str(), unknown.end), ("", 0));
}

/// ts: while a design job runs, readDesignLog never splits a UTF-8 character
#[tokio::test]
async fn while_a_design_job_runs_read_design_log_never_splits_a_utf_8_character() {
    let h = Harness::new().await;
    let flag = h.path("more");
    // "a", then the first two bytes of "€" (E2 82 AC); the third byte and a newline follow once asked.
    let job = h.start_node(&format!(
        r#"process.stdout.write(Buffer.from([0x61, 0xe2, 0x82]));
           const timer = setInterval(() => {{ if (require("node:fs").existsSync({flag:?})) {{ clearInterval(timer); process.stdout.write(Buffer.from([0xac, 0x0a])); }} }}, 10);
           setInterval(() => {{}}, 1000);"#
    ));
    eventually("the half character", || h.output_bytes(&job.id) == 3).await;
    let half = h.design.read_design_log(&job.id, 0, 4096).await;
    assert_eq!(half.text, "a");
    assert_eq!(half.next, 1, "the cursor stops before the incomplete character");
    assert_eq!(half.end, 3);
    std::fs::write(&flag, "").unwrap();
    eventually("the rest of the character", || h.output_bytes(&job.id) == 5).await;
    let rest = h.design.read_design_log(&job.id, half.next, 4096).await;
    assert_eq!((rest.text.as_str(), rest.next), ("€\n", 5), "the next read returns the whole character");
    // A cursor on a continuation byte starts at the next character.
    let inside = h.design.read_design_log(&job.id, 2, 4096).await;
    assert_eq!((inside.from, inside.text.as_str()), (4, "\n"));
    // A read cut short by max_bytes also ends on a character boundary.
    let short = h.design.read_design_log(&job.id, 0, 3).await;
    assert_eq!((short.text.as_str(), short.next), ("a", 1));
    h.design.shutdown().await;
}

/// ts: a design job that ended mid-character returns every byte, so next reaches end
#[tokio::test]
async fn a_design_job_that_ended_mid_character_returns_every_byte_so_next_reaches_end() {
    let h = Harness::new().await;
    let job = h.start_node("process.stdout.write(Buffer.from([0x61, 0xe2, 0x82]))");
    h.ended(&job.id).await;
    let read = h.design.read_design_log(&job.id, 0, 4096).await;
    assert_eq!((read.next, read.end), (3, 3));
    assert!(read.text.starts_with('a'));
}

/// ts: stopDesign ends the group, children included
#[tokio::test]
async fn stop_design_ends_the_group_children_included() {
    let h = Harness::new().await;
    let pid_file = h.path("child.pid");
    let job = h.start_node(&format!(
        r#"const {{ spawn }} = require("node:child_process"); const fs = require("node:fs");
           const child = spawn(process.execPath, ["-e", "process.on('SIGTERM', () => {{}}); setInterval(() => {{}}, 1000)"], {{ stdio: "ignore" }});
           fs.writeFileSync({pid_file:?}, String(child.pid)); setInterval(() => {{}}, 1000);"#
    ));
    let child = await_number(&pid_file, "the child pid").await;
    let _end = KillAtEnd(child);
    assert!(alive(child).await);
    assert_eq!(h.design.stop_design(&job.id).await.unwrap().state, DesignJobState::Stopped);
    await_gone(child, "the SIGTERM-ignoring child to end").await;
    // A second stop is a no-op.
    assert_eq!(h.design.stop_design(&job.id).await.unwrap().state, DesignJobState::Stopped);
}

/// ts: a design job's sockets include a listener started by a setsid grandchild, with its address, and stopDesign ends it
#[tokio::test]
async fn a_design_jobs_sockets_include_a_listener_started_by_a_setsid_grandchild_and_stop_design_ends_it() {
    let h = Harness::new().await;
    let port_file = h.path("port");
    let grandchild = format!(
        r#"const s = require("node:net").createServer().listen(0, "127.0.0.1", () => require("node:fs").writeFileSync({port_file:?}, String(s.address().port)));"#
    );
    // `detached` makes the child call setsid(): a new session and process group.
    let job = h.start_node(&format!(
        r#"require("node:child_process").spawn(process.execPath, ["-e", {}], {{ stdio: "ignore", detached: true }}); setInterval(() => {{}}, 1000);"#,
        json!(grandchild)
    ));
    let port = await_number(&port_file, "the grandchild to listen").await;
    let mut found = None;
    for _ in 0..40 {
        let sockets = h.design.design_sockets(vec![job.id.clone()], BTreeMap::new()).await;
        if let Some(JobSockets::Ok { sockets, .. }) = sockets.get(&job.id) {
            found = sockets.iter().find(|socket| u32::from(socket.port) == port).cloned();
        }
        if found.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let socket = found.expect("the grandchild's socket in the job's sockets");
    let _end = KillAtEnd(socket.pid);
    assert_eq!(socket.address, "127.0.0.1");
    let unknown = h.design.design_sockets(vec!["job_00000000".to_owned()], BTreeMap::new()).await;
    assert!(matches!(&unknown["job_00000000"], JobSockets::Err { reason, .. } if reason == "not running"));
    // The setsid grandchild left the group, but it is one of the job's processes: stopping the job
    // ends it too.
    h.design.stop_design(&job.id).await;
    await_gone(socket.pid, "the setsid grandchild to end").await;
}

/// ts: designTail gives a design job's in-memory tail, and nothing for a chat job
#[tokio::test]
async fn design_tail_gives_a_design_jobs_in_memory_tail_and_nothing_for_a_chat_job() {
    let h = Harness::new().await;
    let job = h.start_node("console.log('Local: http://127.0.0.1:5173/')");
    h.ended(&job.id).await;
    assert_eq!(h.design.design_tail(&job.id), "Local: http://127.0.0.1:5173/\n");
    let jobs = h.chat();
    let chat_job = h.start_chat(&jobs, "chat-1", "echo hi").unwrap();
    assert_eq!(h.design.design_tail(&chat_job.id), "");
    assert_eq!(h.design.design_tail("job_00000000"), "");
}

// ── 2c: attached servers share the tick, and Aiden's own processes are known ──

type Look = (Vec<String>, Option<Vec<String>>);

/// ts: designSockets passes attach roots through, and without roots asks exactly as before
#[tokio::test]
async fn design_sockets_passes_attach_roots_through_and_without_roots_asks_exactly_as_before() {
    let calls: Arc<Mutex<Vec<Look>>> = Arc::default();
    let sink = Arc::clone(&calls);
    let h = Harness::with(
        |_| {},
        |jobs| {
            jobs.with_job_sockets(Arc::new(move |groups, roots| {
                let keys = |map: &BTreeMap<String, u32>| map.keys().cloned().collect::<Vec<_>>();
                sink.lock().unwrap().push((keys(groups), roots.map(keys)));
                let asked = groups.keys().chain(roots.into_iter().flat_map(BTreeMap::keys));
                asked.map(|key| (key.clone(), JobSockets::Ok { sockets: Vec::new(), rows: None })).collect()
            }))
        },
    )
    .await;
    let job = h.start_node(FOREVER);
    let ids = vec![job.id.clone()];
    let root = "attach:ws\0docs".to_owned();
    let is_ok = |answers: &BTreeMap<String, JobSockets>, key: &str| matches!(&answers[key], JobSockets::Ok { .. });
    let with_roots = h.design.design_sockets(ids.clone(), BTreeMap::from([(root.clone(), 4242)])).await;
    assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), [(ids.clone(), Some(vec![root.clone()]))]);
    assert!(is_ok(&with_roots, &root) && is_ok(&with_roots, &job.id));
    h.design.design_sockets(ids.clone(), BTreeMap::new()).await;
    assert_eq!(
        std::mem::take(&mut *calls.lock().unwrap()),
        [(ids, None)],
        "no roots: one look for the jobs, as before"
    );
    let roots_only = h.design.design_sockets(Vec::new(), BTreeMap::from([("attach:r".to_owned(), 4242)])).await;
    assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), [(Vec::new(), Some(vec!["attach:r".to_owned()]))]);
    assert!(is_ok(&roots_only, "attach:r"));
    h.design.shutdown().await;
}

/// ts: ownedPids is every running job's tree, design, chat and adopted alike, and nothing else
#[tokio::test]
async fn owned_pids_is_every_running_jobs_tree_design_chat_and_adopted_alike_and_nothing_else() {
    let h = Harness::new().await;
    let jobs = Arc::new(h.chat());
    let design = h.start_node(FOREVER).pid.unwrap();
    let chat = h.start_chat(&jobs, "chat-1", "sleep 30").unwrap().pid;
    let ended = h.start_chat(&jobs, "chat-1", "exit 0").unwrap();
    eventually("the quick job to end", || {
        jobs.get("chat-1", &ended.id).is_some_and(|job| job.state == JobState::Exited)
    })
    .await;
    let id = jobs.new_job_id();
    let mut left = Command::new(&h.node)
        .args(["-e", FOREVER])
        .env(BACKGROUND_JOB_MARKER, &id)
        .process_group(0)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let group = left.id().unwrap();
    let _end = KillAtEnd(group);
    tokio::spawn(async move { left.wait().await.ok() });
    let adopted = jobs.adopt(AdoptInput {
        id: &id,
        chat_id: "chat-1",
        workspace_id: "ws-1",
        command: "node server.cjs &",
        description: None,
        group: group as i32,
        output: None,
    });
    assert!(adopted.unwrap().is_some());
    let own = std::process::id();
    let row = |pid, ppid, pgid| ProcessRow { pid, ppid, pgid, uid: 501, ident: None };
    let rows = [
        row(design, own, design),
        row(900_001, design, 900_001), // a setsid child of the design job
        row(chat, own, chat),
        row(ended.pid, own, ended.pid), // an ended job's pid, reused or not
        row(group, 1, group),
        row(900_002, group, group),
        row(900_003, 1, 900_003), // a stranger
    ];
    // What Connect running server… asks: both registries of the profile.
    let running = Arc::clone(&jobs);
    h.design.own_groups_of(Arc::new(move || running.running_groups()));
    let owned: BTreeSet<u32> = h.design.owned_pids(&rows).into_iter().collect();
    assert_eq!(owned, BTreeSet::from([design, 900_001, chat, group, 900_002]));
    h.design.shutdown().await;
}
