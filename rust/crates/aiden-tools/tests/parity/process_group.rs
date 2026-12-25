//! port-of: main/shared/process-group.test.ts
//!
//! Stopping a command's process group, through the bounded shell that runs every command and
//! check against a real `sh`. The MCP half of the file is in `aiden-mcp`'s parity suite.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_tools::bounded_shell::{
    BoundedShellHooks, BoundedShellOptions, BoundedShellResult, GroupProbe, SystemGroupProbe,
    run_bounded_shell_command, run_bounded_shell_command_with,
};
use rustix::process::{Pid, test_kill_process, test_kill_process_group};

fn options(command: &str, timeout: Duration) -> BoundedShellOptions {
    BoundedShellOptions {
        command: command.to_owned(),
        cwd: std::env::temp_dir(),
        env: vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
        timeout,
        max_output_bytes: 1024 * 1024,
        signal: None,
        input: None,
        clock: Arc::new(SystemClock::new()),
    }
}

/// The real process table, remembering each signal (`true` = SIGKILL) and the group.
#[derive(Default)]
struct Watched {
    signals: Mutex<Vec<bool>>,
    group: Mutex<Option<i32>>,
}

impl GroupProbe for Watched {
    fn exists(&self, group: i32) -> bool {
        *self.group.lock().unwrap() = Some(group);
        SystemGroupProbe.exists(group)
    }
    fn signal(&self, group: i32, force: bool) {
        self.signals.lock().unwrap().push(force);
        SystemGroupProbe.signal(group, force);
    }
}

impl Watched {
    fn signals(&self) -> Vec<bool> {
        self.signals.lock().unwrap().clone()
    }
    fn group_gone(&self) -> bool {
        let group = self.group.lock().unwrap().expect("the group was looked at");
        test_kill_process_group(Pid::from_raw(group).unwrap()).is_err()
    }
}

fn run_probed(options: &BoundedShellOptions, probe: &dyn GroupProbe) -> BoundedShellResult {
    let hooks = BoundedShellHooks { probe: Some(probe), ..BoundedShellHooks::default() };
    run_bounded_shell_command_with(options, hooks).expect("spawned").0
}

fn eventually_gone(stdout: &str) -> bool {
    let pid = Pid::from_raw(stdout.trim().parse().expect("a pid")).expect("a positive pid");
    let clock = SystemClock::new();
    let (_tx, rx) = mpsc::channel::<()>();
    let deadline = clock.monotonic() + Duration::from_secs(5);
    while clock.monotonic() < deadline {
        if test_kill_process(pid).is_err() {
            return true;
        }
        rx.recv_timeout(Duration::from_millis(20)).ok();
    }
    false
}

const STUBBORN_JOB: &str = r#"trap "" TERM; sleep 30 & echo $!; exit 3"#;

/// ts: termination keeps escalating after the leader closes until a SIGTERM-ignoring descendant is gone
#[test]
fn termination_keeps_escalating_after_the_leader_closes_until_a_sigterm_ignoring_descendant_is_gone() {
    let probe = Watched::default();
    // The descendant holds none of the leader's pipes, so the leader closes on SIGTERM alone.
    let command =
        r#"sh -c 'trap "" TERM; while kill -0 "$0"; do sleep 0.05; done' $PPID >/dev/null 2>&1 & echo $!; wait"#;
    let result = run_probed(&options(command, Duration::from_millis(1_500)), &probe);
    assert!(result.timed_out);
    assert_eq!(result.exit_code, None, "SIGTERM ended the leader");
    assert_eq!(probe.signals(), [false, true], "SIGKILL must still reach the group after the leader closed");
    assert!(eventually_gone(&result.stdout));
}

/// ts: a finished termination means the group is gone, not that SIGKILL was sent
#[test]
fn a_finished_termination_means_the_group_is_gone_not_that_sigkill_was_sent() {
    let probe = Watched::default();
    let command = r#"trap "" TERM; while kill -0 $PPID; do sleep 0.05; done"#;
    let result = run_probed(&options(command, Duration::from_millis(500)), &probe);
    assert!(result.timed_out);
    assert_eq!(probe.signals(), [false, true]);
    assert!(probe.group_gone(), "the command returned while its group was still there");
}

/// ts: a group that outlives SIGKILL is reported unconfirmed, never stopped
#[test]
fn a_group_that_outlives_sigkill_is_reported_unconfirmed_never_stopped() {
    struct Stuck;
    impl GroupProbe for Stuck {
        fn exists(&self, _group: i32) -> bool {
            true
        }
        fn still_runs(&self, _group: i32) -> bool {
            true
        }
    }
    let result = run_probed(&options(STUBBORN_JOB, Duration::from_secs(20)), &Stuck);
    assert_eq!(result.exit_code, Some(3));
    assert!(!result.background_stopped, "a group that never ended must not be called stopped");
}

/// ts: zombies nobody reaped do not count against a stopped group
#[test]
fn zombies_nobody_reaped_do_not_count_against_a_stopped_group() {
    #[derive(Default)]
    struct Zombies(AtomicUsize);
    impl GroupProbe for Zombies {
        fn exists(&self, _group: i32) -> bool {
            true
        }
        fn still_runs(&self, _group: i32) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst);
            false
        }
    }
    let probe = Zombies::default();
    let result = run_probed(&options(STUBBORN_JOB, Duration::from_secs(20)), &probe);
    assert!(result.background_stopped);
    assert_eq!(probe.0.load(Ordering::SeqCst), 1, "a zombie-only group must confirm on the first look");
}

/// ts: termination finishes as soon as the group exits instead of waiting out the grace period
#[test]
fn termination_finishes_as_soon_as_the_group_exits_instead_of_waiting_out_the_grace_period() {
    let probe = Watched::default();
    let result = run_probed(&options("exec sleep 30", Duration::from_millis(200)), &probe);
    assert!(result.timed_out);
    assert_eq!(probe.signals(), [false], "one SIGTERM, and no SIGKILL once the group is gone");
    assert!(probe.group_gone());
}

/// ts: an unrequested termination is already finished and signals nothing
#[test]
fn an_unrequested_termination_is_already_finished_and_signals_nothing() {
    let probe = Watched::default();
    let result = run_probed(&options("echo done", Duration::from_secs(20)), &probe);
    assert_eq!((result.exit_code, result.stdout.as_str()), (Some(0), "done\n"));
    assert!(!result.background_stopped && !result.timed_out && !result.aborted);
    assert!(probe.signals().is_empty());
}

/// ts: a leader whose background job keeps stdout open settles after the drain window
#[test]
fn a_leader_whose_background_job_keeps_stdout_open_settles_after_the_drain_window() {
    let probe = Watched::default();
    let command = "while kill -0 $PPID; do sleep 1; done & echo $!; exit 3";
    let result = run_probed(&options(command, Duration::from_secs(60)), &probe);
    assert_eq!(result.exit_code, Some(3));
    assert!(!result.timed_out, "the drain window settles it, not the deadline");
    assert!(result.background_stopped);
    assert_eq!(probe.signals().first(), Some(&false), "the job was still running when the command settled");
    assert!(eventually_gone(&result.stdout), "the job holding the pipe is stopped with its group");
}

/// ts: a spawn failure rejects the exit wait
#[test]
fn a_spawn_failure_rejects_the_exit_wait() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = options("echo never", Duration::from_secs(20));
    options.cwd = dir.path().join("missing");
    let error = run_bounded_shell_command(&options).expect_err("nothing can start there");
    assert!(error.to_string().contains("os error 2"), "{error}");
}

/// ts: capped output drops a cut trailing character instead of showing U+FFFD
#[test]
fn capped_output_drops_a_cut_trailing_character_instead_of_showing_u_fffd() {
    let full = "héllo €";
    let mut options = options(&format!("printf '{full}'"), Duration::from_secs(20));
    options.max_output_bytes = full.len() - 1;
    let cut = run_bounded_shell_command(&options).unwrap();
    assert!(cut.output_limit_exceeded);
    assert_eq!(cut.stdout, "héllo ");
    options.max_output_bytes = full.len();
    let whole = run_bounded_shell_command(&options).unwrap();
    assert!(!whole.output_limit_exceeded);
    assert_eq!(whole.stdout, full);
}
