//! port-of: main/services/bounded-shell-command.test.ts
//!
//! The bounded shell against a real `sh`: a command finishes when its shell
//! exits, even when something it backgrounded still holds the output.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_tools::bounded_shell::{
    BoundedShellHooks, BoundedShellOptions, BoundedShellResult, ShellOutputStream, run_bounded_shell_command,
    run_bounded_shell_command_with,
};
use rustix::process::{Pid, Signal, kill_process, test_kill_process};

fn options(command: &str) -> BoundedShellOptions {
    let path = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_owned();
    BoundedShellOptions {
        command: command.to_owned(),
        cwd: std::env::temp_dir(),
        env: vec![("PATH".to_owned(), path)],
        timeout: Duration::from_secs(20),
        max_output_bytes: 1024 * 1024,
        signal: None,
        input: None,
        clock: Arc::new(SystemClock::new()),
    }
}

fn run(options: &BoundedShellOptions) -> BoundedShellResult {
    run_bounded_shell_command(options).expect("spawned")
}

fn pid_of(stdout: &str) -> Pid {
    let raw: i32 = stdout.trim().parse().unwrap_or_else(|_| panic!("{stdout}"));
    Pid::from_raw(raw).expect("a positive pid")
}

fn alive(pid: Pid) -> bool {
    test_kill_process(pid).is_ok()
}

/// Polls through a channel timeout (no thread sleep), like the TS `waitUntil`.
fn wait_until(clock: &SystemClock, condition: impl Fn() -> bool, within: Duration) -> bool {
    let (_tx, rx) = mpsc::channel::<()>();
    let deadline = clock.monotonic() + within;
    while clock.monotonic() < deadline {
        if condition() {
            return true;
        }
        rx.recv_timeout(Duration::from_millis(25)).ok();
    }
    condition()
}

/// ts: a backgrounded child holding the output does not hold the command to its deadline
#[test]
fn a_backgrounded_child_holding_the_output_does_not_hold_the_command_to_its_deadline() {
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let result = run(&options("sleep 30 & echo hi"));
    let elapsed = clock.monotonic() - started;
    assert!(elapsed < Duration::from_secs(5), "finished in {elapsed:?}");
    assert_eq!(result.stdout, "hi\n");
    assert_eq!(result.exit_code, Some(0));
    assert!(!result.timed_out);
    assert!(!result.aborted);
}

/// ts: what the command left running on its output is stopped once the command is done, and says so
#[test]
fn what_the_command_left_running_on_its_output_is_stopped_once_the_command_is_done_and_says_so() {
    let result = run(&options("sleep 30 & echo $!"));
    let pid = pid_of(&result.stdout);
    assert!(result.background_stopped);
    assert!(wait_until(&SystemClock::new(), || !alive(pid), Duration::from_secs(3)), "the background sleep is gone");
}

/// ts: a background process that redirected its output away keeps running
#[test]
fn a_background_process_that_redirected_its_output_away_keeps_running() {
    let result = run(&options("nohup sleep 30 >/dev/null 2>&1 & echo $!"));
    let pid = pid_of(&result.stdout);
    struct Kill(Pid);
    impl Drop for Kill {
        fn drop(&mut self) {
            kill_process(self.0, Signal::KILL).ok();
        }
    }
    let _cleanup = Kill(pid);
    assert_eq!(result.exit_code, Some(0));
    assert!(!result.background_stopped);
    // Past the drain and the SIGKILL grace period, it is still running.
    let (_tx, rx) = mpsc::channel::<()>();
    rx.recv_timeout(Duration::from_millis(1_500)).ok();
    assert!(alive(pid), "the detached server is still running");
}

/// ts: output written just before exit is kept in full, with the exit code
#[test]
fn output_written_just_before_exit_is_kept_in_full_with_the_exit_code() {
    let result = run(&options("head -c 300000 /dev/zero | tr '\\0' a; echo done >&2; exit 3"));
    assert_eq!(result.stdout.len(), 300_000);
    assert_eq!(result.stderr, "done\n");
    assert_eq!(result.exit_code, Some(3));
}

/// ts: the deadline still stops a command that never exits
#[test]
fn the_deadline_still_stops_a_command_that_never_exits() {
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let mut opts = options("sleep 30");
    opts.timeout = Duration::from_millis(200);
    let result = run(&opts);
    assert!(result.timed_out);
    assert!(clock.monotonic() - started < Duration::from_secs(5));
}

// rust-only: main's "onChunk streams UTF-8 decoded stdout and stderr before process exit"
#[test]
fn chunks_are_whole_characters_and_arrive_before_the_command_ends() {
    // The command ends only once the first line was seen, so it cannot arrive after the end.
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(
        "printf '\\360\\237'; sleep 0.06; printf '\\232\\200\\n'; echo err-line >&2; \
         while [ ! -e seen ] && [ -d \"$PWD\" ]; do sleep 0.01; done; echo second",
    );
    options.cwd = dir.path().to_owned();
    let chunks = std::cell::RefCell::new(Vec::new());
    let on_chunk = |stream: ShellOutputStream, text: &str| {
        chunks.borrow_mut().push((stream, text.to_owned()));
        if text.contains('\n') && stream == ShellOutputStream::Stdout {
            std::fs::write(dir.path().join("seen"), "").unwrap();
        }
    };
    let hooks = BoundedShellHooks { on_chunk: Some(&on_chunk), ..BoundedShellHooks::default() };
    let (result, _) = run_bounded_shell_command_with(&options, hooks).unwrap();
    assert!(!result.timed_out);
    assert_eq!((result.exit_code, result.stdout.as_str()), (Some(0), "\u{1F680}\nsecond\n"));
    let of = |stream| -> String {
        chunks.borrow().iter().filter(|(from, _)| *from == stream).map(|(_, text)| text.as_str()).collect()
    };
    assert_eq!(of(ShellOutputStream::Stdout), "\u{1F680}\nsecond\n");
    assert_eq!(of(ShellOutputStream::Stderr), "err-line\n");
}

/// rust: a process that left the group (setsid) and still holds the output does not hold the
/// command past the drain. No signal to the group reaches it, so waiting for EOF would block
/// until it exits; TS destroys the streams when the drain runs out.
#[test]
fn a_process_that_left_the_group_and_holds_the_output_does_not_hold_the_command() {
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let result = run(&options("perl -e 'use POSIX; POSIX::setsid(); sleep 8' & echo started"));
    let elapsed = clock.monotonic() - started;
    assert!(elapsed < Duration::from_secs(5), "finished in {elapsed:?}");
    assert_eq!(result.stdout, "started\n");
    assert_eq!(result.exit_code, Some(0));
    assert!(!result.timed_out);
}

/// rust: the deadline still bounds a command whose escaped child holds the output.
#[test]
fn the_deadline_bounds_a_command_whose_escaped_child_holds_the_output() {
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let mut opts = options("perl -e 'use POSIX; POSIX::setsid(); sleep 9' & sleep 20");
    opts.timeout = Duration::from_millis(500);
    let result = run(&opts);
    let elapsed = clock.monotonic() - started;
    assert!(result.timed_out);
    assert!(elapsed < Duration::from_secs(5), "finished in {elapsed:?}");
}

#[test]
fn run_command_children_see_only_the_allowlisted_environment() {
    let snapshot = aiden_core::EnvSnapshot::from_pairs([
        ("PATH", "/usr/bin:/bin"),
        ("HOME", "/tmp/aiden-home"),
        ("OPENAI_API_KEY", "sk-should-never-leak"),
        ("AWS_SECRET_ACCESS_KEY", "aws-should-never-leak"),
        ("GITHUB_TOKEN", "ghp-should-never-leak"),
    ]);
    let env = aiden_tools::bounded_shell::run_command_base_env(&snapshot);
    let mut options = options("env");
    options.env = env;
    let result = run(&options);
    assert!(result.stdout.contains("HOME=/tmp/aiden-home"), "{}", result.stdout);
    for leaked in ["sk-should-never-leak", "aws-should-never-leak", "ghp-should-never-leak"] {
        assert!(!result.stdout.contains(leaked), "{leaked} reached the child: {}", result.stdout);
    }
}
