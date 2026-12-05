//! Ports main/services/bounded-shell-command.ts
//!
//! Runs one shell command in its own process group with a deadline and an
//! output cap. A timeout, the cap or an abort stops the whole group: SIGTERM
//! first, SIGKILL a second later for anything still running. The result waits
//! for that cleanup. When the shell exits but a background job still holds its
//! output pipe, the command settles after a short drain and the group is
//! stopped instead of waiting for the job or the deadline.
//!
//! The environment is passed in whole (already hardened by the caller); the
//! process's own environment is never inherited. `releaseLeftoversAfterMs`
//! (handing leftovers to a background job) and `recordGroup` (hook checks)
//! are v0.2.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::Clock;
use aiden_core::EnvSnapshot;
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

const KILL_GRACE: Duration = Duration::from_millis(1_000);
const PIPE_DRAIN: Duration = Duration::from_millis(1_000);
/// How long cleanup waits for the group after SIGKILL before calling it unconfirmed.
const CLEANUP_CONFIRM: Duration = Duration::from_millis(2_000);
const POLL: Duration = Duration::from_millis(25);

/// The variables a `run_command` child inherits from the app's environment. Everything else
/// (provider keys, cloud credentials, tokens) stays out of reach of the model and of every
/// device that can read the transcript. The desktop and `aiden serve` both use this list.
pub const RUN_COMMAND_BASE_ENV: [&str; 5] = ["PATH", "LANG", "SHELL", "USER", "HOME"];

/// The allowlisted base environment for `run_command` children, in [`RUN_COMMAND_BASE_ENV`]
/// order; variables the snapshot lacks are left out.
pub fn run_command_base_env(env: &EnvSnapshot) -> Vec<(String, String)> {
    RUN_COMMAND_BASE_ENV.iter().filter_map(|k| env.get(k).map(|v| ((*k).to_owned(), v.to_owned()))).collect()
}

/// `BoundedShellCommandOptions`.
#[derive(Clone)]
pub struct BoundedShellOptions {
    /// The command, run by `/bin/sh -c`.
    pub command: String,
    /// Working directory.
    pub cwd: PathBuf,
    /// The whole environment (hardened by the caller).
    pub env: Vec<(String, String)>,
    /// Deadline.
    pub timeout: Duration,
    /// Combined stdout and stderr bytes kept; more stops the command.
    pub max_output_bytes: usize,
    /// Cancellation.
    pub signal: Option<AbortSignal>,
    /// Written to stdin, which is then closed. Without it stdin is ignored.
    pub input: Option<String>,
    /// Monotonic time for the deadline and drains.
    pub clock: Arc<dyn Clock>,
}

/// `BoundedShellCommandResult`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BoundedShellResult {
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
    /// Exit code; `None` when a signal ended the shell or it never ran.
    pub exit_code: Option<i32>,
    /// The deadline stopped it.
    pub timed_out: bool,
    /// The output cap stopped it.
    pub output_limit_exceeded: bool,
    /// Cancelled.
    pub aborted: bool,
    /// The shell exited but something it started held the output past the drain, so that group was stopped.
    pub background_stopped: bool,
    /// The shell exited on its own and processes it started are still in its group.
    pub leftover_process_group: Option<i32>,
}

/// Why the command could not start.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct SpawnError(#[from] std::io::Error);

enum Event {
    Out { stderr: bool, bytes: Vec<u8> },
    Eof,
    Exit(Option<i32>),
    Abort,
}

fn group_exists(pid: Pid) -> bool {
    test_kill_process_group(pid).is_ok()
}

/// Trims a trailing incomplete UTF-8 sequence when the output was capped, then decodes.
fn decode_capped_utf8(bytes: &[u8], capped: bool) -> String {
    let mut end = bytes.len();
    if capped
        && let Err(error) = std::str::from_utf8(bytes)
        && error.error_len().is_none()
    {
        end = error.valid_up_to();
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn spawn_reader(mut stream: impl Read + Send + 'static, stderr: bool, events: Sender<Event>) {
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 16 * 1024];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if events.send(Event::Out { stderr, bytes: buffer[..n].to_vec() }).is_err() {
                        break;
                    }
                }
            }
        }
        events.send(Event::Eof).ok();
    });
}

struct Terminator {
    pid: Pid,
    requested_at: Option<Duration>,
    killed: bool,
}

impl Terminator {
    fn terminate(&mut self, now: Duration) {
        if self.requested_at.is_none() {
            self.requested_at = Some(now);
            kill_process_group(self.pid, Signal::TERM).ok();
        }
    }

    fn tick(&mut self, now: Duration) {
        if let Some(at) = self.requested_at
            && !self.killed
            && now.saturating_sub(at) >= KILL_GRACE
        {
            self.killed = true;
            if group_exists(self.pid) {
                kill_process_group(self.pid, Signal::KILL).ok();
            }
        }
    }

    fn requested(&self) -> bool {
        self.requested_at.is_some()
    }
}

/// `runBoundedShellCommand`.
pub fn run_bounded_shell_command(options: &BoundedShellOptions) -> Result<BoundedShellResult, SpawnError> {
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Ok(BoundedShellResult { aborted: true, ..BoundedShellResult::default() });
    }
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(&options.command)
        .current_dir(&options.cwd)
        .env_clear()
        .envs(options.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(if options.input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    let pid = Pid::from_child(&child);
    let (events, inbox) = mpsc::channel::<Event>();
    if let (Some(input), Some(mut stdin)) = (options.input.clone(), child.stdin.take()) {
        std::thread::spawn(move || {
            stdin.write_all(input.as_bytes()).ok();
        });
    }
    if let Some(stdout) = child.stdout.take() {
        spawn_reader(stdout, false, events.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_reader(stderr, true, events.clone());
    }
    {
        let events = events.clone();
        std::thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            events.send(Event::Exit(code)).ok();
        });
    }
    let listener = options.signal.as_ref().map(|signal| {
        let events = std::sync::Mutex::new(events.clone());
        signal.add_listener(move || {
            if let Ok(events) = events.lock() {
                events.send(Event::Abort).ok();
            }
        })
    });
    drop(events);

    let clock = &options.clock;
    let started = clock.monotonic();
    let deadline = started + options.timeout;
    let mut terminator = Terminator { pid, requested_at: None, killed: false };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut bytes = 0_usize;
    let mut result = BoundedShellResult::default();
    let mut open_pipes = 2_u8;
    let mut exited_at: Option<Duration> = None;
    let mut pipes_held = false;
    // An abort that raced the listener's registration.
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        result.aborted = true;
        terminator.terminate(clock.monotonic());
    }

    // Once the drain has run out the loop stops waiting for EOF: a process
    // that left the group (setsid, a daemon) can hold the pipes forever and
    // no signal to the group reaches it. TS destroys the streams here.
    while exited_at.is_none() || (open_pipes > 0 && !pipes_held) {
        let now = clock.monotonic();
        terminator.tick(now);
        let mut wake = deadline.saturating_sub(now).min(POLL);
        if let Some(at) = exited_at {
            wake = wake.min((at + PIPE_DRAIN).saturating_sub(now));
        }
        match inbox.recv_timeout(wake.max(Duration::from_millis(1))) {
            Ok(Event::Out { stderr: is_err, bytes: chunk }) => {
                let remaining = options.max_output_bytes.saturating_sub(bytes);
                let kept = &chunk[..chunk.len().min(remaining)];
                if is_err {
                    stderr.extend_from_slice(kept)
                } else {
                    stdout.extend_from_slice(kept)
                }
                bytes += chunk.len();
                if bytes > options.max_output_bytes && !result.output_limit_exceeded {
                    result.output_limit_exceeded = true;
                    terminator.terminate(clock.monotonic());
                }
            }
            Ok(Event::Eof) => open_pipes = open_pipes.saturating_sub(1),
            Ok(Event::Exit(code)) => {
                result.exit_code = code;
                exited_at = Some(clock.monotonic());
            }
            Ok(Event::Abort) => {
                result.aborted = true;
                terminator.terminate(clock.monotonic());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let now = clock.monotonic();
        if !terminator.requested() && now >= deadline {
            result.timed_out = true;
            terminator.terminate(now);
        }
        if let Some(at) = exited_at
            && open_pipes > 0
            && !pipes_held
            && now.saturating_sub(at) >= PIPE_DRAIN
        {
            pipes_held = true;
            terminator.terminate(now);
        }
    }
    if let (Some(signal), Some(id)) = (options.signal.as_ref(), listener) {
        signal.remove_listener(id);
    }

    // Wait for the group's cleanup once anything asked it to stop.
    let mut stop_confirmed = true;
    if terminator.requested() {
        loop {
            let now = clock.monotonic();
            terminator.tick(now);
            if !group_exists(pid) {
                break;
            }
            if terminator.killed
                && now.saturating_sub(terminator.requested_at.unwrap_or(now)) >= KILL_GRACE + CLEANUP_CONFIRM
            {
                stop_confirmed = false;
                break;
            }
            inbox.recv_timeout(POLL).ok();
        }
    }
    // Readers still blocked on a pipe held by a process outside the group
    // exit on their next send instead of queueing output nobody reads.
    drop(inbox);
    let capped = result.output_limit_exceeded;
    result.stdout = decode_capped_utf8(&stdout, capped);
    result.stderr = decode_capped_utf8(&stderr, capped);
    result.background_stopped =
        pipes_held && stop_confirmed && !result.timed_out && !result.output_limit_exceeded && !result.aborted;
    if !pipes_held && !terminator.requested() && group_exists(pid) {
        result.leftover_process_group = Some(pid.as_raw_nonzero().get());
    }
    Ok(result)
}
