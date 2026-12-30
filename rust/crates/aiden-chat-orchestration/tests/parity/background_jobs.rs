//! port-of: main/services/follow-through/background-jobs.test.ts
//!
//! Background jobs run real shell commands here: the claims are about process groups, exits and
//! logs, which a fake process would only restate. The design-mode cases are in
//! `aiden-design-canvas/tests/app_server_b/background_jobs.rs`, beside the registry they run on.

use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_chat_orchestration::answering_runs::{CancelTimer, Schedule};
use aiden_chat_orchestration::background_jobs::{
    AdoptInput, AdoptedJob, BackgroundJobLimitError, BackgroundJobView, BackgroundJobs, JobEndReason, JobLimits,
    JobState, StartJobInput,
};
use aiden_chat_orchestration::chat_settlement::{ChatSettlement, ChatSettlementOptions};
use aiden_chat_orchestration::follow_through::{
    BACKGROUND_JOB_MARKER, ProcessLookups, process_start_time, running_jobs_path, try_process_group_members,
};
use aiden_core::{Clock, SystemClock};
use aiden_goals::{
    CheckRunError, DoneWhenRunResult, GoalCheckInput, GoalCheckResult, GoalCheckRunner, GoalCheckRunnerDeps,
};
use aiden_tools::bounded_shell::{
    BoundedShellError, BoundedShellHooks, BoundedShellOptions, BoundedShellResult, GroupProbe, SystemGroupProbe,
    process_group_still_runs, run_bounded_shell_command, run_bounded_shell_command_with,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

type Ended = Arc<Mutex<Vec<(BackgroundJobView, String)>>>;

fn pause(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    rx.recv_timeout(Duration::from_millis(ms)).ok();
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        pause(25);
    }
    panic!("Timed out waiting for {what}");
}

fn alive(pid: u32) -> bool {
    let out = Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !stat.is_empty() && !stat.starts_with('Z')
}

fn group_runs(group: i32) -> bool {
    SystemGroupProbe.exists(group)
}

fn kill(target: &str) {
    Command::new("/bin/kill").args(["-KILL", "--", target]).stderr(Stdio::null()).status().ok();
}

/// Ends a process (or, when negative, a group) however its test ends.
struct KillAtEnd(String);

impl Drop for KillAtEnd {
    fn drop(&mut self) {
        kill(&self.0);
    }
}

#[expect(clippy::disallowed_methods, reason = "the jobs' shells need the host PATH, as process.env gives them in TS")]
fn env() -> Vec<(String, String)> {
    std::env::vars().collect()
}

fn marked_env(marker: &str) -> Vec<(String, String)> {
    let mut env = env();
    env.retain(|(name, _)| name != BACKGROUND_JOB_MARKER);
    env.push((BACKGROUND_JOB_MARKER.to_owned(), marker.to_owned()));
    env
}

/// The registry as the TS harness builds it; `ended` holds what the chat would hear.
fn harness(dir: &Path) -> (BackgroundJobs, Ended) {
    let ended: Ended = Arc::default();
    let sink = Arc::clone(&ended);
    let jobs = BackgroundJobs::new(dir)
        .with_on_ended(Arc::new(move |job, tail| sink.lock().unwrap().push((job.clone(), tail.to_owned()))))
        .with_stop_grace(Duration::from_millis(500));
    (jobs, ended)
}

struct Extra<'a> {
    chat_id: &'a str,
    description: Option<&'a str>,
    stop_when_chat_settles: bool,
}

impl Default for Extra<'_> {
    fn default() -> Self {
        Self { chat_id: "chat-1", description: None, stop_when_chat_settles: false }
    }
}

fn start_with(
    jobs: &BackgroundJobs,
    dir: &Path,
    command: &str,
    extra: Extra<'_>,
) -> Result<BackgroundJobView, BackgroundJobLimitError> {
    let job = jobs.start(StartJobInput {
        chat_id: extra.chat_id,
        workspace_id: "ws-1",
        cwd: dir,
        command,
        description: extra.description,
        env: env(),
        stop_when_chat_settles: extra.stop_when_chat_settles,
    })?;
    // A TS `start` nobody settles is not waited on; here the starter says so.
    jobs.set_watched(&job.id, false);
    Ok(job)
}

fn start(jobs: &BackgroundJobs, dir: &Path, command: &str) -> BackgroundJobView {
    start_with(jobs, dir, command, Extra::default()).unwrap()
}

fn start_in(jobs: &BackgroundJobs, dir: &Path, command: &str, chat_id: &str) -> BackgroundJobView {
    start_with(jobs, dir, command, Extra { chat_id, ..Extra::default() }).unwrap()
}

fn state(jobs: &BackgroundJobs, chat_id: &str, id: &str) -> Option<JobState> {
    jobs.get(chat_id, id).map(|job| job.state)
}

fn output(jobs: &BackgroundJobs, id: &str) -> String {
    jobs.read("chat-1", id, 20_000).unwrap().1
}

fn read_number(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

fn await_number(file: &Path, what: &str) -> u32 {
    eventually(what, || read_number(file).is_some());
    read_number(file).unwrap()
}

fn ledger(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(running_jobs_path(dir)).unwrap_or_default()).unwrap_or(Value::Null)
}

fn ledger_ids(dir: &Path) -> Vec<String> {
    let doc = ledger(dir);
    let jobs = doc["jobs"].as_array().cloned().unwrap_or_default();
    jobs.iter().map(|entry| entry["id"].as_str().unwrap().to_owned()).collect()
}

fn write_ledger(dir: &Path, jobs: Value) {
    let path = running_jobs_path(dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json!({ "version": 1, "jobs": jobs }).to_string()).unwrap();
}

/// A started job's log names, in the folder its logs live in.
fn logs(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.join("logs"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// ts: a job runs in the workspace folder and the chat hears how it ended, with its output
#[test]
fn a_job_runs_in_the_workspace_folder_and_the_chat_hears_how_it_ended_with_its_output() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let extra = Extra { description: Some("Run the\nbuild"), ..Extra::default() };
    let job = start_with(&jobs, dir.path(), r#"pwd; echo "build broke" >&2; exit 3"#, extra).unwrap();
    assert_eq!(job.state, JobState::Running);
    assert_eq!(job.description.as_deref(), Some("Run the build"), "the label is one line");
    eventually("the job to end", || ended.lock().unwrap().len() == 1);
    let (view, tail) = ended.lock().unwrap()[0].clone();
    assert_eq!(view.state, JobState::Failed);
    assert_eq!(view.exit_code, Some(3));
    assert_eq!(view.describe_end(), "exited with code 3");
    let real = dir.path().canonicalize().unwrap();
    assert!(tail.contains(&*real.to_string_lossy()), "the command ran in the workspace folder: {tail}");
    assert!(tail.contains("build broke"), "stderr is captured with stdout");
    let (read, text, _) = jobs.read("chat-1", &job.id, 20_000).unwrap();
    assert_eq!(read.state, JobState::Failed);
    assert!(text.contains("build broke"));
    // The log file holds the same output.
    assert!(std::fs::read_to_string(jobs.log_path(&job.id)).unwrap().contains("build broke"));
}

/// ts: jobs belong to their chat: another chat cannot list, read or stop them
#[test]
fn jobs_belong_to_their_chat_another_chat_cannot_list_read_or_stop_them() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let job = start(&jobs, dir.path(), "sleep 30");
    assert_eq!(jobs.list("chat-2"), []);
    assert!(jobs.read("chat-2", &job.id, 100).unwrap_err().contains("no background job"));
    assert!(jobs.stop("chat-2", &job.id, JobEndReason::Person).unwrap_err().contains("no background job"));
    assert_eq!(state(&jobs, "chat-1", &job.id), Some(JobState::Running));
}

/// ts: stopping a job ends everything it started and is not reported as ending by itself
#[test]
fn stopping_a_job_ends_everything_it_started_and_is_not_reported_as_ending_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let pid_file = dir.path().join("grandchild.pid");
    let job = start(&jobs, dir.path(), &format!("sleep 60 & echo $! > '{}'; wait", pid_file.display()));
    let grandchild = await_number(&pid_file, "the grandchild pid");
    assert!(alive(grandchild));
    let stopped = jobs.stop("chat-1", &job.id, JobEndReason::Person).unwrap();
    assert_eq!(stopped.state, JobState::Stopped);
    assert_eq!(stopped.end_reason, Some(JobEndReason::Person));
    eventually("the grandchild to end", || !alive(grandchild));
    assert!(ended.lock().unwrap().is_empty(), "a stop someone asked for is not news for the chat");
}

/// ts: a job whose shell exits while something it started holds the output ends, and takes that with it
#[test]
fn a_job_whose_shell_exits_while_something_it_started_holds_the_output_ends_and_takes_that_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let jobs = jobs.with_stop_grace(Duration::from_millis(200));
    let job = start(&jobs, dir.path(), "sleep 30 & echo $!; sleep 0.2; exit 0");
    eventually("the job to end", || state(&jobs, "chat-1", &job.id) != Some(JobState::Running));
    let left_behind: u32 = output(&jobs, &job.id).lines().next().unwrap().parse().unwrap();
    assert!(left_behind > 1);
    assert_eq!(state(&jobs, "chat-1", &job.id), Some(JobState::Exited));
    eventually("the chat to hear that it ended", || ended.lock().unwrap().len() == 1);
    eventually("what it left running to end", || !alive(left_behind));
}

/// ts: a job that ignores the polite stop is forced after the grace period
#[test]
fn a_job_that_ignores_the_polite_stop_is_forced_after_the_grace_period() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_stop_grace(Duration::from_millis(200));
    let job = start(&jobs, dir.path(), "trap '' TERM; echo ready; while [ -d \"$PWD\" ]; do sleep 0.1; done");
    eventually("the trap to be set", || output(&jobs, &job.id).contains("ready"));
    let clock = SystemClock::new();
    let began = clock.monotonic();
    let stopped = jobs.stop("chat-1", &job.id, JobEndReason::Agent).unwrap();
    assert_eq!(stopped.state, JobState::Stopped);
    assert!(clock.monotonic() - began >= Duration::from_millis(150), "the forced stop waited for the grace period");
}

/// ts: a start that the caller watches reports its own quick end instead of a chat notice
#[test]
fn a_start_that_the_caller_watches_reports_its_own_quick_end_instead_of_a_chat_notice() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let watched = |command: &str| {
        jobs.start(StartJobInput {
            chat_id: "chat-1",
            workspace_id: "ws-1",
            cwd: dir.path(),
            command,
            description: None,
            env: env(),
            stop_when_chat_settles: false,
        })
        .unwrap()
    };
    let job = watched("echo done");
    let settled = jobs.settle("chat-1", &job.id, Duration::from_secs(5)).unwrap();
    assert_eq!(settled.state, JobState::Exited);
    assert!(ended.lock().unwrap().is_empty(), "the tool result already told the agent");
    let slow = watched("sleep 0.3; exit 1");
    let still_running = jobs.settle("chat-1", &slow.id, Duration::from_millis(20)).unwrap();
    assert_eq!(still_running.state, JobState::Running);
    eventually("the slow job to be reported", || ended.lock().unwrap().len() == 1);
    assert_eq!(ended.lock().unwrap()[0].0.id, slow.id, "once nobody waits, the end is news again");
}

/// ts: a job whose output passes the size limit is stopped and the chat hears why
#[test]
fn a_job_whose_output_passes_the_size_limit_is_stopped_and_the_chat_hears_why() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let jobs = jobs.with_max_log_bytes(64 * 1024);
    start(&jobs, dir.path(), "while [ -d \"$PWD\" ]; do echo 0123456789012345678901234567890123456789; done");
    eventually("the output limit to stop the job", || ended.lock().unwrap().len() == 1);
    let (view, tail) = ended.lock().unwrap()[0].clone();
    assert_eq!(view.state, JobState::Stopped);
    assert_eq!(view.end_reason, Some(JobEndReason::OutputLimit));
    assert!(tail.contains("output passed"), "{}", &tail[tail.len().saturating_sub(200)..]);
    assert_eq!(view.describe_end(), "stopped: its output passed the size limit");
}

/// ts: reads keep the newest output and say when older output was left out
#[test]
fn reads_keep_the_newest_output_and_say_when_older_output_was_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let job = start(&jobs, dir.path(), "for i in $(seq 1 2000); do echo line-$i; done");
    eventually("the job to end", || ended.lock().unwrap().len() == 1);
    let (_, text, truncated) = jobs.read("chat-1", &job.id, 500).unwrap();
    assert!(truncated);
    assert!(text.chars().count() <= 500);
    assert!(text.ends_with("line-2000\n"));
    assert!(!text.contains("line-1\n"));
}

fn limits(running_per_chat: usize, running: usize, finished: usize) -> JobLimits {
    JobLimits { running_per_chat, running, finished }
}

/// ts: a chat can run at most its share of jobs at once
#[test]
fn a_chat_can_run_at_most_its_share_of_jobs_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_limits(limits(2, 3, 50));
    start(&jobs, dir.path(), "sleep 30");
    start(&jobs, dir.path(), "sleep 30");
    let refused = start_with(&jobs, dir.path(), "sleep 30", Extra::default()).unwrap_err().message;
    assert!(refused.contains("already has 2 background jobs running"), "{refused}");
    start_in(&jobs, dir.path(), "sleep 30", "chat-2");
    let third = start_with(&jobs, dir.path(), "sleep 30", Extra { chat_id: "chat-3", ..Extra::default() });
    let refused = third.unwrap_err().message;
    assert!(refused.contains("Aiden already has 3 background jobs running"), "{refused}");
    assert_eq!(jobs.running_count(None), 3);
}

/// A clock that moves one step each time it is read.
struct Steps(AtomicI64);

impl Clock for Steps {
    fn now_ms(&self) -> i64 {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
    fn monotonic(&self) -> Duration {
        Duration::from_millis(self.now_ms() as u64)
    }
}

/// ts: finished jobs across many chats are capped, oldest first, and their logs go too
#[test]
fn finished_jobs_across_many_chats_are_capped_oldest_first_and_their_logs_go_too() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_limits(limits(10, 20, 3)).with_clock(Arc::new(Steps(AtomicI64::new(1_000))));
    let changed: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&changed);
    jobs.on_chat_change(Arc::new(move |chat_id| sink.lock().unwrap().push(chat_id.to_owned())));
    let mut changes_before_cap = 0;
    for chat_id in ["chat-1", "chat-2", "chat-3", "chat-4", "chat-5"] {
        if chat_id == "chat-4" {
            changes_before_cap = changed.lock().unwrap().len();
        }
        let job = start_in(&jobs, dir.path(), "true", chat_id);
        eventually("the chat's job to end", || state(&jobs, chat_id, &job.id) == Some(JobState::Exited));
    }
    assert_eq!(jobs.list("chat-1"), []);
    assert_eq!(jobs.list("chat-2"), []);
    assert_eq!(["chat-3", "chat-4", "chat-5"].map(|chat_id| jobs.list(chat_id).len()), [1, 1, 1]);
    eventually("the forgotten jobs' logs to be removed", || logs(dir.path()).len() == 3);
    assert!(
        changed.lock().unwrap()[changes_before_cap..].contains(&"chat-1".to_owned()),
        "a chat whose finished job was dropped hears about it"
    );
}

/// ts: over the global cap, the busiest chat gives up a finished job before a quiet chat loses its only one
#[test]
fn over_the_global_cap_the_busiest_chat_gives_up_a_finished_job_before_a_quiet_chat_loses_its_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_limits(limits(10, 20, 3)).with_clock(Arc::new(Steps(AtomicI64::new(1_000))));
    let run = |chat_id: &str| {
        let job = start_in(&jobs, dir.path(), "true", chat_id);
        eventually("the job to end", || state(&jobs, chat_id, &job.id) == Some(JobState::Exited));
        job.id
    };
    let quiet = run("chat-quiet");
    let busy = [run("chat-busy"), run("chat-busy"), run("chat-busy")];
    let ids = |chat_id: &str| {
        let mut ids: Vec<String> = jobs.list(chat_id).into_iter().map(|job| job.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids("chat-quiet"), [quiet]);
    let mut newest = busy[1..].to_vec();
    newest.sort();
    assert_eq!(ids("chat-busy"), newest);
}

/// ts: stopping a chat's jobs for deletion forgets them and their logs
#[test]
fn stopping_a_chats_jobs_for_deletion_forgets_them_and_their_logs() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let job = start(&jobs, dir.path(), "sleep 30");
    assert!(jobs.log_path(&job.id).exists());
    jobs.stop_chat("chat-1", JobEndReason::ChatDeleted, true);
    assert_eq!(jobs.list("chat-1"), []);
    assert!(!jobs.log_path(&job.id).exists());
}

/// Real timers that run `faster` than asked.
fn quick_schedule(delay: Duration) -> Schedule {
    Arc::new(move |_, run| {
        let cancelled = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            pause(delay.as_millis() as u64);
            if !seen.load(Ordering::SeqCst) {
                run();
            }
        });
        let cancel: CancelTimer = Box::new(move || cancelled.store(true, Ordering::SeqCst));
        cancel
    })
}

/// ts: once a quiet chat's window runs out, only its jobs that asked for it stop, and the chat is not told
#[test]
fn once_a_quiet_chats_window_runs_out_only_its_jobs_that_asked_for_it_stop_and_the_chat_is_not_told() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let jobs = Arc::new(jobs);
    let (has, stop) = (Arc::clone(&jobs), Arc::clone(&jobs));
    let settlement = ChatSettlement::new(ChatSettlementOptions {
        has_stoppable_jobs: Arc::new(move |chat_id| has.has_settle_stoppable(chat_id)),
        is_chat_busy: Arc::new(|_| false),
        stop_settled: Arc::new(move |chat_id| {
            stop.stop_settled(chat_id);
            Ok(())
        }),
        schedule: quick_schedule(Duration::from_millis(150)),
        log: None,
    });
    let settles = |chat_id, description| Extra { chat_id, description, stop_when_chat_settles: true };
    let preview = start_with(&jobs, dir.path(), "sleep 60", settles("chat-1", Some("Run the preview"))).unwrap();
    let wanted = Extra { description: Some("Run the server the person wants"), ..Extra::default() };
    let kept = start_with(&jobs, dir.path(), "sleep 60", wanted).unwrap();
    let elsewhere = start_with(&jobs, dir.path(), "sleep 60", settles("chat-2", None)).unwrap();
    assert!(preview.stop_when_chat_settles);
    assert!(!kept.stop_when_chat_settles);

    settlement.run_started("chat-1", "run-1");
    settlement.run_ended("chat-1", "run-1");
    eventually("the opted-in job to stop", || state(&jobs, "chat-1", &preview.id) == Some(JobState::Stopped));
    let stopped = jobs.get("chat-1", &preview.id).unwrap();
    assert_eq!(stopped.end_reason, Some(JobEndReason::ChatSettled));
    assert_eq!(stopped.describe_end(), "stopped after the chat went quiet");
    let running = Some(JobState::Running);
    assert_eq!(state(&jobs, "chat-1", &kept.id), running, "a job that did not opt in keeps running");
    assert_eq!(state(&jobs, "chat-2", &elsewhere.id), running, "another chat's job waits for its own chat");
    assert!(!settlement.is_armed("chat-1"), "nothing is left to stop in that chat");
    assert!(ended.lock().unwrap().is_empty(), "a stop for being quiet is not news for the chat");
    settlement.shutdown();
}

/// ts: quitting stops an opted-in job like any other, and the next launch has nothing to stop for being quiet
#[test]
fn quitting_stops_an_opted_in_job_like_any_other_and_the_next_launch_has_nothing_to_stop_for_being_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let extra = Extra { stop_when_chat_settles: true, ..Extra::default() };
    let job = start_with(&jobs, dir.path(), "sleep 60", extra).unwrap();
    assert!(jobs.has_settle_stoppable("chat-1"));
    jobs.shutdown();
    assert_eq!(jobs.get("chat-1", &job.id).unwrap().end_reason, Some(JobEndReason::AppQuit));
    let (relaunched, _) = harness(dir.path());
    relaunched.reap_previous_launch();
    assert!(!relaunched.has_settle_stoppable("chat-1"));
    assert_eq!(relaunched.list("chat-1"), [], "jobs do not come back after a restart");
}

/// ts: after quitting, no new job starts
#[test]
fn after_quitting_no_new_job_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let job = start(&jobs, dir.path(), "sleep 30");
    jobs.shutdown();
    assert_eq!(jobs.get("chat-1", &job.id).unwrap().end_reason, Some(JobEndReason::AppQuit));
    assert!(ended.lock().unwrap().is_empty());
    let refused = start_with(&jobs, dir.path(), "echo hi", Extra::default()).unwrap_err().message;
    assert!(refused.contains("closing"), "{refused}");
}

/// A process leading its own group, reaped by a thread as init would once Aiden is gone.
fn spawn_group(command: &mut Command) -> (u32, KillAtEnd) {
    let mut child: Child =
        command.process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let pid = child.id();
    std::thread::spawn(move || child.wait().ok());
    (pid, KillAtEnd(format!("-{pid}")))
}

const ANOTHER_TIME: &str = "Thu Jan  1 00:00:00 1970";

/// ts: the next launch stops a job a crash left running, but never a reused pid
#[test]
fn the_next_launch_stops_a_job_a_crash_left_running_but_never_a_reused_pid() {
    let dir = tempfile::tempdir().unwrap();
    let (leftover, _end) = spawn_group(Command::new("sleep").arg("60"));
    let (bystander, _end_too) = spawn_group(Command::new("sleep").arg("60"));
    let leftover_start = process_start_time(leftover).expect("ps reports a start time");
    let (jobs, _) = harness(dir.path());
    std::fs::create_dir_all(dir.path().join("logs")).unwrap();
    std::fs::write(jobs.log_path("job_0000aaaa"), "old output").unwrap();
    write_ledger(
        dir.path(),
        json!([
            { "id": "job_0000aaaa", "pid": leftover, "processStart": leftover_start },
            // This pid now names a process that started at another time: not one of ours.
            { "id": "job_0000bbbb", "pid": bystander, "processStart": ANOTHER_TIME },
        ]),
    );
    assert_eq!(jobs.reap_previous_launch(), 1);
    eventually("the leftover job to end", || !alive(leftover));
    assert!(alive(bystander), "a process that only shares the pid number is left alone");
    assert!(logs(dir.path()).is_empty() && !running_jobs_path(dir.path()).exists(), "old logs and the record go");
}

/// `node`, whose environment `ps` can read: macOS hides Apple platform binaries' environments,
/// including sh and sleep.
fn node() -> PathBuf {
    let out = Command::new("node").args(["-p", "process.execPath"]).output().expect("node runs");
    PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let file = dir.join(name);
    std::fs::write(&file, body).unwrap();
    file
}

/// ts: after a crash, what an ended shell left in its group is stopped only when it carries that job's marker
#[test]
fn after_a_crash_what_an_ended_shell_left_in_its_group_is_stopped_only_when_it_carries_that_jobs_marker() {
    let dir = tempfile::tempdir().unwrap();
    let node = node();
    // Each shell exits at once and leaves a process in its group, as a job can after Aiden crashed.
    let leave_behind = |marker: &str, file: &Path| {
        let pid_file = dir.path().join(format!("{marker}.pid"));
        let command = format!("'{}' '{}' & echo $! > '{}'", node.display(), file.display(), pid_file.display());
        let mut shell = Command::new("/bin/sh")
            .args(["-c", &command])
            .env(BACKGROUND_JOB_MARKER, marker)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let group = shell.id();
        shell.wait().unwrap();
        let leftover = await_number(&pid_file, "the leftover pid");
        (group, leftover, KillAtEnd(leftover.to_string()))
    };
    let late_file = dir.path().join("late.pid");
    let ready_file = dir.path().join("ready");
    let waiter = script(dir.path(), "waiter.cjs", "setInterval(() => {}, 1_000);\n");
    // This job's leftover starts another process as it is asked to end.
    let ending = script(
        dir.path(),
        "ending.cjs",
        &format!(
            r#"
const {{ spawn }} = require("node:child_process");
const {{ writeFileSync }} = require("node:fs");
process.on("SIGTERM", () => {{
  const child = spawn(process.execPath, [{waiter:?}], {{ stdio: "ignore" }});
  child.unref();
  writeFileSync({late_file:?}, String(child.pid));
  process.exit(0);
}});
writeFileSync({ready_file:?}, "ready");
setInterval(() => {{}}, 1_000);
"#
        ),
    );
    let (ours, our_leftover, _end) = leave_behind("job_0000aaaa", &ending);
    let (another, other_leftover, _end_too) = leave_behind("job_0000bbbb", &waiter);
    eventually("the TERM handler to be ready", || ready_file.exists());
    write_ledger(
        dir.path(),
        json!([
            { "id": "job_0000aaaa", "pid": ours, "processStart": ANOTHER_TIME },
            // The same group number now holds processes of some other job: not this record's.
            { "id": "job_0000cccc", "pid": another, "processStart": ANOTHER_TIME },
        ]),
    );
    let (jobs, _) = harness(dir.path());
    assert_eq!(jobs.reap_previous_launch(), 1);
    let late = read_number(&late_file).expect("the leftover started a process while it ended");
    let _end_late = KillAtEnd(late.to_string());
    assert!(!alive(our_leftover), "what the ended shell left behind has ended");
    assert!(!alive(late), "and so has what it started while ending");
    assert!(alive(other_leftover), "processes without this job's marker are left alone");
    assert!(!running_jobs_path(dir.path()).exists(), "nothing is left to recover");
}

/// ts: a job whose marked processes outlive cleanup stays in the record for the next launch
#[test]
fn a_job_whose_marked_processes_outlive_cleanup_stays_in_the_record_for_the_next_launch() {
    let dir = tempfile::tempdir().unwrap();
    let (group, _end) = spawn_group(Command::new("sleep").arg("60"));
    // A pid above every platform's limit: signalling it never ends it, so it stands in for a
    // process that won't stop.
    let unstoppable = (1 << 22) + 1;
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_lookups(ProcessLookups {
        group_members: Arc::new(move |pgid| Ok(if pgid == group { vec![unstoppable] } else { Vec::new() })),
        has_environment: Arc::new(move |pid, entry| {
            Ok(pid == unstoppable && entry == "AIDEN_BACKGROUND_JOB=job_0000dddd")
        }),
        ..ProcessLookups::default()
    });
    let leftover = json!({ "id": "job_0000dddd", "pid": group, "processStart": ANOTHER_TIME });
    write_ledger(dir.path(), json!([leftover]));
    assert_eq!(jobs.reap_previous_launch(), 0, "a job still running is not reported as stopped");
    assert_eq!(ledger(dir.path())["jobs"], json!([leftover]));
    let job = start(&jobs, dir.path(), "sleep 30");
    assert_eq!(ledger_ids(dir.path()), ["job_0000dddd", &job.id], "saving this launch's jobs keeps it");
}

// ── What run_command leaves running ──────────────────────────────────────────

fn shell_options(dir: &Path, command: String, env: Vec<(String, String)>) -> BoundedShellOptions {
    BoundedShellOptions {
        command,
        cwd: dir.to_path_buf(),
        env,
        timeout: Duration::from_secs(10),
        max_output_bytes: 10_000,
        signal: None,
        input: None,
        clock: Arc::new(SystemClock::new()),
    }
}

/// Runs `node script &` as `run_command` would; returns the group it left running.
fn leave_server_running(dir: &Path, marker: &str, body: &str) -> (i32, KillAtEnd) {
    let file = script(dir, &format!("{marker}.cjs"), body);
    let command = format!("'{}' '{}' > /dev/null 2>&1 &", node().display(), file.display());
    let result = run_bounded_shell_command(&shell_options(dir, command, marked_env(marker))).unwrap();
    assert_eq!(result.exit_code, Some(0));
    let group = result.leftover_process_group.expect("the shell exited and left its server in the group");
    (group, KillAtEnd(format!("-{group}")))
}

fn adopt_in(
    jobs: &BackgroundJobs,
    id: &str,
    group: i32,
    chat_id: &str,
) -> Result<Option<AdoptedJob>, BackgroundJobLimitError> {
    jobs.adopt(AdoptInput { id, chat_id, workspace_id: "ws-1", command: "x &", description: None, group, output: None })
}

fn adopt(jobs: &BackgroundJobs, id: &str, group: i32) {
    assert!(adopt_in(jobs, id, group, "chat-1").unwrap().is_some());
}

const FOREVER: &str = "setInterval(() => {}, 1_000);\n";

/// Lookups that fail while the returned switch is on.
fn failing_lookups() -> (ProcessLookups, Arc<AtomicBool>) {
    let fail = Arc::new(AtomicBool::new(false));
    let failing = Arc::clone(&fail);
    let lookups = ProcessLookups {
        group_members: Arc::new(move |pgid| {
            if failing.load(Ordering::SeqCst) {
                return Err("ps timed out".to_owned());
            }
            try_process_group_members(pgid)
        }),
        ..ProcessLookups::default()
    };
    (lookups, fail)
}

/// ts: a server a command left running becomes a job of the chat that shows its port and stops with Stop
#[test]
fn a_server_a_command_left_running_becomes_a_job_of_the_chat_that_shows_its_port_and_stops_with_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let id = jobs.new_job_id();
    let port_file = dir.path().join("port");
    let (group, _end) = leave_server_running(
        dir.path(),
        &id,
        &format!(
            r#"
const {{ writeFileSync }} = require("node:fs");
const listener = require("node:net").createServer().listen(0, "127.0.0.1", () => {{
  writeFileSync({port_file:?}, String(listener.address().port));
}});
"#
        ),
    );
    let port = await_number(&port_file, "the server to listen") as u16;
    let adopted = jobs
        .adopt(AdoptInput {
            id: &id,
            chat_id: "chat-1",
            workspace_id: "ws-1",
            command: "node server.cjs &",
            description: Some("Start the API"),
            group,
            output: None,
        })
        .unwrap();
    assert!(adopted.is_some());
    assert_eq!(jobs.get("chat-1", &id).unwrap().origin.as_deref(), Some("command"));
    assert_eq!(jobs.running_count(Some("chat-1")), 1);
    assert!(output(&jobs, &id).contains("does not see its output"));
    eventually("the server's port to be listed", || {
        jobs.refresh_ports();
        jobs.get("chat-1", &id).unwrap().ports.contains(&port)
    });
    let stopped = jobs.stop("chat-1", &id, JobEndReason::Person).unwrap();
    assert_eq!(stopped.state, JobState::Stopped);
    assert!(stopped.ports.is_empty(), "a stopped job lists no address");
    assert_eq!(stopped.describe_end(), "stopped");
    eventually("the server's group to end", || !group_runs(group));
    assert!(ended.lock().unwrap().is_empty(), "a stop someone asked for is not announced");
}

/// ts: a command's leftovers are adopted only under the marker that command carried
#[test]
fn a_commands_leftovers_are_adopted_only_under_the_marker_that_command_carried() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let (group, _end) = leave_server_running(dir.path(), "job_0000cccc", FOREVER);
    assert_eq!(adopt_in(&jobs, "job_0000dddd", group, "chat-1"), Ok(None));
    assert_eq!(jobs.list("chat-1"), []);
}

/// ts: an adopted job that ends by itself reads as ended, and the chat is not told
#[test]
fn an_adopted_job_that_ends_by_itself_reads_as_ended_and_the_chat_is_not_told() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, ended) = harness(dir.path());
    let jobs = jobs.with_adopted_poll(Duration::from_millis(50));
    let id = jobs.new_job_id();
    let (group, _end) = leave_server_running(dir.path(), &id, "setTimeout(() => {}, 1_500);\n");
    adopt(&jobs, &id, group);
    eventually("the adopted job to end", || state(&jobs, "chat-1", &id) == Some(JobState::Exited));
    assert_eq!(jobs.get("chat-1", &id).unwrap().describe_end(), "ended");
    assert!(ended.lock().unwrap().is_empty());
}

/// A marked server that starts an unmarked helper in its own group, then does `then`.
fn server_with_unmarked_helper(pid_file: &Path, then: &str) -> String {
    format!(
        r#"const {{ spawn }} = require("node:child_process");
const env = {{ ...process.env }};
delete env.AIDEN_BACKGROUND_JOB;
const helper = spawn("sleep", ["60"], {{ env, stdio: "ignore" }});
require("node:fs").writeFileSync({pid_file:?}, String(helper.pid));
{then}
"#
    )
}

/// ts: an adopted job ends when its own processes do, even while an unmarked helper keeps the group
#[test]
fn an_adopted_job_ends_when_its_own_processes_do_even_while_an_unmarked_helper_keeps_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_adopted_poll(Duration::from_millis(50));
    let id = jobs.new_job_id();
    let pid_file = dir.path().join("helper.pid");
    let body = server_with_unmarked_helper(&pid_file, "setTimeout(() => process.exit(0), 1_500);");
    let (group, _end) = leave_server_running(dir.path(), &id, &body);
    let helper = await_number(&pid_file, "the helper to start");
    adopt(&jobs, &id, group);
    eventually("the adopted job to end", || state(&jobs, "chat-1", &id) == Some(JobState::Exited));
    assert!(alive(helper), "the unmarked helper was never the job's, and is left alone");
    assert_eq!(jobs.running_count(Some("chat-1")), 0, "an ended job no longer takes a place");
}

/// ts: deleting a chat whose job could not be confirmed stopped keeps owning that job
#[test]
fn deleting_a_chat_whose_job_could_not_be_confirmed_stopped_keeps_owning_that_job() {
    let dir = tempfile::tempdir().unwrap();
    let (lookups, fail) = failing_lookups();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_lookups(lookups);
    let id = jobs.new_job_id();
    let (group, _end) = leave_server_running(dir.path(), &id, FOREVER);
    adopt(&jobs, &id, group);
    fail.store(true, Ordering::SeqCst);
    let refused = jobs.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap_err();
    assert!(refused.contains("confirm") && refused.contains("stopped"), "{refused}");
    jobs.stop_chat("chat-1", JobEndReason::ChatDeleted, true);
    assert!(group_runs(group), "the server still runs");
    assert_eq!(jobs.running_count(Some("chat-1")), 1, "Aiden still owns it, so quitting will stop it");
    // The next save (another chat's job starting) still keeps it, so the next launch can stop it
    // after a crash.
    let other = start_in(&jobs, dir.path(), "sleep 30", "chat-2");
    let saved = ledger_ids(dir.path());
    assert!(saved.contains(&other.id) && saved.contains(&id), "{saved:?}");
    fail.store(false, Ordering::SeqCst);
    jobs.shutdown();
    assert_eq!(state(&jobs, "chat-1", &id), Some(JobState::Stopped), "quitting stopped it");
}

/// ts: quitting stops what commands left running, like any job
#[test]
fn quitting_stops_what_commands_left_running_like_any_job() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let id = jobs.new_job_id();
    let (group, _end) = leave_server_running(dir.path(), &id, FOREVER);
    adopt(&jobs, &id, group);
    jobs.shutdown();
    let view = jobs.get("chat-1", &id).unwrap();
    assert_eq!(view.state, JobState::Stopped);
    assert_eq!(view.end_reason, Some(JobEndReason::AppQuit));
    assert!(!group_runs(group));
}

/// ts: Stop on a job a command left running ends only the processes carrying its marker
#[test]
fn stop_on_a_job_a_command_left_running_ends_only_the_processes_carrying_its_marker() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let id = jobs.new_job_id();
    let pid_file = dir.path().join("unmarked.pid");
    let body = server_with_unmarked_helper(&pid_file, "setInterval(() => {}, 1_000);");
    let (group, _end) = leave_server_running(dir.path(), &id, &body);
    let unmarked = await_number(&pid_file, "the helper to start");
    adopt(&jobs, &id, group);
    let stopped = jobs.stop("chat-1", &id, JobEndReason::Person).unwrap();
    assert_eq!(stopped.state, JobState::Stopped);
    assert!(alive(unmarked), "a process in the group without the marker is left alone");
}

/// ts: a Stop that cannot see the processes leaves the job running, and a later Stop ends it
#[test]
fn a_stop_that_cannot_see_the_processes_leaves_the_job_running_and_a_later_stop_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let (lookups, fail) = failing_lookups();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_lookups(lookups);
    let id = jobs.new_job_id();
    let (group, _end) = leave_server_running(dir.path(), &id, FOREVER);
    adopt(&jobs, &id, group);
    fail.store(true, Ordering::SeqCst);
    let unconfirmed = jobs.stop("chat-1", &id, JobEndReason::Person).unwrap();
    assert_eq!(unconfirmed.state, JobState::Running, "it is not shown as stopped while it may still run");
    assert_eq!(jobs.running_count(Some("chat-1")), 1);
    fail.store(false, Ordering::SeqCst);
    assert_eq!(jobs.stop("chat-1", &id, JobEndReason::Person).unwrap().state, JobState::Stopped);
}

/// ts: after a Stop that could not see the processes, a job that then ends by itself reads as ended
#[test]
fn after_a_stop_that_could_not_see_the_processes_a_job_that_then_ends_by_itself_reads_as_ended() {
    let dir = tempfile::tempdir().unwrap();
    let (lookups, fail) = failing_lookups();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_lookups(lookups);
    let id = jobs.new_job_id();
    let quit = dir.path().join("quit");
    let body =
        format!(r#"setInterval(() => {{ if (require("node:fs").existsSync({quit:?})) process.exit(0); }}, 25);"#);
    let (group, _end) = leave_server_running(dir.path(), &id, &body);
    adopt(&jobs, &id, group);
    fail.store(true, Ordering::SeqCst);
    assert_eq!(jobs.stop("chat-1", &id, JobEndReason::Person).unwrap().state, JobState::Running);
    fail.store(false, Ordering::SeqCst);
    // The Stop never reached it; it ends on its own later.
    std::fs::write(&quit, "").unwrap();
    eventually("the job to end by itself", || jobs.list("chat-1")[0].state != JobState::Running);
    let ended = &jobs.list("chat-1")[0];
    assert_eq!(ended.state, JobState::Exited, "not shown as stopped by the person");
    assert_eq!(ended.end_reason, None);
}

/// ts: what a command leaves running is not taken over past the chat's job limit
#[test]
fn what_a_command_leaves_running_is_not_taken_over_past_the_chats_job_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_limits(limits(1, 20, 50));
    let id = jobs.new_job_id();
    let (group, _end) = leave_server_running(dir.path(), &id, FOREVER);
    start(&jobs, dir.path(), "sleep 30");
    assert!(adopt_in(&jobs, &id, group, "chat-1").is_err());
    assert_eq!(jobs.list("chat-1").len(), 1, "only the job that was already running is listed");
    // Another chat still has room.
    assert!(adopt_in(&jobs, &id, group, "chat-2").unwrap().is_some());
}

/// ts: a straggler that exits right after the command is not listed as a job
#[test]
fn a_straggler_that_exits_right_after_the_command_is_not_listed_as_a_job() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, _) = harness(dir.path());
    let id = jobs.new_job_id();
    let (group, _end) = leave_server_running(dir.path(), &id, "setTimeout(() => {}, 100);\n");
    assert_eq!(adopt_in(&jobs, &id, group, "chat-1"), Ok(None));
    assert_eq!(jobs.list("chat-1"), []);
}

/// What `goalChecks.run` does with a real shell: the command waits until its group is recorded.
struct CheckDeps {
    dir: PathBuf,
    jobs: Arc<BackgroundJobs>,
    group: Arc<AtomicI32>,
    probe: Option<Arc<dyn GroupProbe>>,
}

#[async_trait]
impl GoalCheckRunnerDeps for CheckDeps {
    async fn run(
        &self,
        input: &GoalCheckInput,
        _signal: CancellationToken,
    ) -> Result<DoneWhenRunResult, CheckRunError> {
        let id = self.jobs.new_job_id();
        let options = shell_options(&self.dir, input.command.clone(), marked_env(&id));
        let record = |pid: i32| {
            self.group.store(pid, Ordering::SeqCst);
            self.jobs.record_check_group(&id, pid, &input.workspace_id, &input.chat_id)
        };
        let hooks = BoundedShellHooks {
            record_group: Some(&record),
            probe: self.probe.as_deref(),
            ..BoundedShellHooks::default()
        };
        match run_bounded_shell_command_with(&options, hooks) {
            Ok((BoundedShellResult { exit_code, timed_out, aborted, stdout, .. }, _)) => {
                Ok(DoneWhenRunResult { exit_code, timed_out, aborted, output: stdout })
            }
            Err(BoundedShellError::Interrupted(summary)) => Err(CheckRunError::Interrupted(summary)),
            Err(error) => Err(CheckRunError::Failed(error.to_string())),
        }
    }
}

struct CheckHarness {
    checks: GoalCheckRunner,
    group: Arc<AtomicI32>,
}

impl CheckHarness {
    fn new(dir: &Path, jobs: &Arc<BackgroundJobs>, group: Arc<AtomicI32>, probe: Option<Arc<dyn GroupProbe>>) -> Self {
        let deps = CheckDeps { dir: dir.to_path_buf(), jobs: Arc::clone(jobs), group: Arc::clone(&group), probe };
        Self { checks: GoalCheckRunner::new(Arc::new(deps)), group }
    }

    async fn check(&self, command: &str) -> GoalCheckResult {
        let input = GoalCheckInput {
            command: command.to_owned(),
            workspace_id: "ws-1".to_owned(),
            chat_id: "chat-1".to_owned(),
        };
        self.checks.run(input, CancellationToken::new()).await
    }

    fn group(&self) -> i32 {
        self.group.load(Ordering::SeqCst)
    }
}

fn passed(result: &GoalCheckResult) -> bool {
    matches!(result, GoalCheckResult::Finished { passed: true, .. })
}

/// ts: a check whose recovery record cannot be saved waits without running or waking the agent
#[tokio::test]
async fn a_check_whose_recovery_record_cannot_be_saved_waits_without_running_or_waking_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let jobs = Arc::new(harness(dir.path()).0);
    let run = CheckHarness::new(dir.path(), &jobs, Arc::default(), None);
    // A file at the ledger directory path forces the actual persistence step to fail.
    let ledger_dir = running_jobs_path(dir.path()).parent().unwrap().to_path_buf();
    std::fs::write(&ledger_dir, "original").unwrap();
    // Stopped, not failed: the goal pauses with the reason instead of starting a round.
    let GoalCheckResult::Stopped { summary } = run.check("touch executed").await else {
        panic!("the check must not finish");
    };
    assert_eq!(summary, "Could not save the check’s recovery record. The command was not started.");
    assert!(run.group() > 1 && !alive(run.group() as u32), "the gated shell exited");
    assert!(!dir.path().join("executed").exists());
    assert_eq!(std::fs::read_to_string(&ledger_dir).unwrap(), "original");
    jobs.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap();

    std::fs::remove_file(&ledger_dir).unwrap();
    assert!(passed(&run.check("touch executed").await));
    assert!(dir.path().join("executed").exists());
    assert_eq!(ledger(dir.path())["jobs"], json!([]));
}

/// ts: a release write failure after verified exit preserves the command result and allows removal
#[tokio::test]
async fn a_release_write_failure_after_verified_exit_preserves_the_command_result_and_allows_removal() {
    let dir = tempfile::tempdir().unwrap();
    let errors: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&errors);
    let (jobs, _) = harness(dir.path());
    let jobs = Arc::new(jobs.with_log(Arc::new(move |_, error| sink.lock().unwrap().push(error.to_owned()))));
    let run = CheckHarness::new(dir.path(), &jobs, Arc::default(), None);
    // The admitted command moves its ledger aside and leaves a regular file in its place. The last
    // committed ledger remains available for relaunch.
    let completed = run.check("mv background-jobs saved-ledger && touch background-jobs").await;
    assert!(passed(&completed), "{completed:?}");
    assert!(errors.lock().unwrap().iter().any(|error| error.contains("File exists")), "{errors:?}");
    let saved = dir.path().join("saved-ledger");
    let previous: Value = serde_json::from_str(&std::fs::read_to_string(saved.join("running.json")).unwrap()).unwrap();
    assert_eq!(previous["jobs"][0]["pid"], json!(run.group()));
    assert!(!alive(run.group() as u32));
    jobs.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap();
    std::fs::remove_file(dir.path().join("background-jobs")).unwrap();
    std::fs::rename(&saved, dir.path().join("background-jobs")).unwrap();
    let (restored, _) = harness(dir.path());
    assert_eq!(restored.reap_previous_launch(), 0);
    restored.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap();
    assert!(!running_jobs_path(dir.path()).exists());
}

/// The OS refuses every signal to the group.
struct SignalDenied;

impl GroupProbe for SignalDenied {
    fn signal(&self, _group: i32, _force: bool) {}
}

/// ts: a denied check-group stop retains recovery ownership and blocks only its workspace
#[tokio::test]
async fn a_denied_check_group_stop_retains_recovery_ownership_and_blocks_only_its_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let jobs = Arc::new(harness(dir.path()).0);
    let run = CheckHarness::new(dir.path(), &jobs, Arc::default(), Some(Arc::new(SignalDenied)));
    let outcome = run.check("sleep 60 </dev/null >/dev/null 2>&1 & echo $! > child").await;
    let _end = KillAtEnd(format!("-{}", run.group()));
    let GoalCheckResult::Stopped { summary } = outcome else { panic!("the check must not finish") };
    let unconfirmed = |message: &str| message.contains("confirm") && message.contains("check stopped");
    assert!(unconfirmed(&summary), "{summary}");
    let child = read_number(&dir.path().join("child")).unwrap();
    assert!(alive(child));
    let recorded_group = || ledger(dir.path())["jobs"][0]["pid"].clone();
    jobs.stop_workspace("ws-other", JobEndReason::AccessChanged).unwrap();
    assert!(unconfirmed(&jobs.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap_err()));
    assert_eq!(recorded_group(), json!(run.group()));
    // Simulate a relaunch where the original leader is gone and the live descendant's marker is
    // hidden. Recovery cannot safely signal it.
    let (restored, _) = harness(dir.path());
    let restored = restored
        .with_lookups(ProcessLookups { has_environment: Arc::new(|_, _| Ok(false)), ..ProcessLookups::default() });
    assert_eq!(restored.reap_previous_launch(), 0);
    assert!(unconfirmed(&restored.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap_err()));
    assert_eq!(recorded_group(), json!(run.group()));
    kill(&format!("-{}", run.group()));
    eventually("the surviving descendant to exit", || !alive(child));
    restored.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap();
    assert_eq!(ledger(dir.path())["jobs"], json!([]));
}

/// A group whose processes never seem to go.
struct NeverGone;

impl GroupProbe for NeverGone {
    fn exists(&self, _group: i32) -> bool {
        true
    }
    fn still_runs(&self, _group: i32) -> bool {
        true
    }
}

/// ts: a shell's background job that cannot be confirmed gone is not reported stopped
#[test]
fn a_shells_background_job_that_cannot_be_confirmed_gone_is_not_reported_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = shell_options(dir.path(), "sleep 30 &\necho started".to_owned(), env());
    // Falls inside cleanup: the command itself finished well before this.
    options.timeout = Duration::from_millis(1_500);
    let hooks = BoundedShellHooks { probe: Some(&NeverGone), ..BoundedShellHooks::default() };
    let (result, _) = run_bounded_shell_command_with(&options, hooks).unwrap();
    assert_eq!(result.exit_code, Some(0));
    assert!(!result.timed_out);
    assert!(!result.background_stopped);
}

/// ts: an adoption racing with shutdown never registers a job or writes it after close
#[test]
fn an_adoption_racing_with_shutdown_never_registers_a_job_or_writes_it_after_close() {
    let dir = tempfile::tempdir().unwrap();
    let (entered, lookup_entered) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let (jobs, _) = harness(dir.path());
    let jobs = jobs.with_settle(Duration::ZERO).with_lookups(ProcessLookups {
        group_members: Arc::new(move |pgid| {
            entered.send(()).unwrap();
            held.lock().unwrap().recv().unwrap();
            Ok(vec![pgid])
        }),
        has_environment: Arc::new(|_, _| Ok(true)),
        ..ProcessLookups::default()
    });
    let id = jobs.new_job_id();
    let (pid, _end) = spawn_group(Command::new("sleep").arg("30").env(BACKGROUND_JOB_MARKER, &id));
    std::thread::scope(|scope| {
        let adopting = scope.spawn(|| adopt_in(&jobs, &id, pid as i32, "chat-1"));
        lookup_entered.recv().unwrap();
        jobs.shutdown();
        release.send(()).unwrap();
        assert_eq!(adopting.join().unwrap(), Ok(None));
    });
    assert_eq!(jobs.list_all(), []);
    assert_eq!(ledger_ids(dir.path()), Vec::<String>::new());
}

/// ts: an unconfirmed adopted stop blocks workspace teardown and stays in running.json across shutdown
#[test]
fn an_unconfirmed_adopted_stop_blocks_workspace_teardown_and_stays_in_running_json_across_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let fail = Arc::new(AtomicBool::new(false));
    let (members_fail, environment_fail) = (Arc::clone(&fail), Arc::clone(&fail));
    let (jobs, _) = harness(dir.path());
    let id = jobs.new_job_id();
    let (pid, _end) = spawn_group(Command::new("sleep").arg("30").env(BACKGROUND_JOB_MARKER, &id));
    let marker = format!("{BACKGROUND_JOB_MARKER}={id}");
    let jobs = jobs.with_settle(Duration::ZERO).with_lookups(ProcessLookups {
        group_members: Arc::new(move |pgid| match members_fail.load(Ordering::SeqCst) {
            true => Err("ps unavailable".to_owned()),
            false => Ok(if pgid == pid { vec![pid] } else { Vec::new() }),
        }),
        has_environment: Arc::new(move |asked, entry| match environment_fail.load(Ordering::SeqCst) {
            true => Err("proc unreadable".to_owned()),
            false => Ok(asked == pid && entry == marker),
        }),
        ..ProcessLookups::default()
    });
    adopt(&jobs, &id, pid as i32);
    fail.store(true, Ordering::SeqCst);
    let refused = jobs.stop_workspace("ws-1", JobEndReason::AccessChanged).unwrap_err();
    assert!(refused.contains("confirm") && refused.contains("background jobs stopped"), "{refused}");
    assert_eq!(state(&jobs, "chat-1", &id), Some(JobState::Running));
    jobs.shutdown();
    assert_eq!(state(&jobs, "chat-1", &id), Some(JobState::Running));
    assert!(process_group_still_runs(pid as i32));
    let entries = ledger(dir.path())["jobs"].as_array().cloned().unwrap();
    assert!(entries.iter().any(|entry| entry["id"] == json!(id) && entry["pid"] == json!(pid)), "{entries:?}");
}

/// Who waits for the chat's work sees a job until its end was told, and hears of the change after.
#[test]
fn a_job_blocks_its_chat_until_its_end_was_told() {
    let dir = tempfile::tempdir().unwrap();
    let (telling, told) = mpsc::channel();
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let jobs = BackgroundJobs::new(dir.path()).with_on_ended(Arc::new(move |_, _| {
        telling.send(()).ok();
        wait.lock().unwrap().recv_timeout(Duration::from_secs(10)).ok();
    }));
    let settling = Extra { chat_id: "chat-2", stop_when_chat_settles: true, ..Extra::default() };
    let server = start_with(&jobs, dir.path(), "sleep 60", settling).unwrap();
    assert!(!jobs.has_blocking("chat-2"), "a job that stops with its chat holds nothing up");

    let job = start(&jobs, dir.path(), "sleep 1");
    assert!(jobs.has_blocking("chat-1"));
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&heard);
    jobs.on_chat_change(Arc::new(move |chat_id| sink.lock().unwrap().push(chat_id.to_owned())));
    told.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(state(&jobs, "chat-1", &job.id), Some(JobState::Exited));
    assert!(jobs.has_blocking("chat-1"));
    assert!(heard.lock().unwrap().is_empty());

    go.send(()).unwrap();
    eventually("the chat to hear of the end", || !heard.lock().unwrap().is_empty());
    assert!(!jobs.has_blocking("chat-1"));
    jobs.stop("chat-2", &server.id, JobEndReason::Agent).unwrap();
}
