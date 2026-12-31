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
//! process's own environment is never inherited.
//! [`run_bounded_shell_command_releasing`] is `releaseLeftoversAfterMs`: leftovers that still hold
//! the output are handed to the caller with their unread output instead of being stopped.
//! [`BoundedShellHooks::record_group`] is `recordGroup`: a check's shell waits behind its stdin until
//! its process group is durably recorded.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::Clock;
use aiden_core::EnvSnapshot;
use aiden_shared::agent_command_environment::{with_non_interactive_defaults, without_aiden_credentials};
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

/// The environment of the programs Aiden starts (terminals, Git, connectors): the app's environment
/// with the macOS GUI-launch tool folders appended to `PATH`, minus Aiden's own credentials. Tooling
/// variables (`GH_TOKEN`, `NPM_TOKEN`) stay so builds and package managers can authenticate. The
/// desktop and `aiden serve` both use this.
pub fn agent_program_env(env: &EnvSnapshot) -> Vec<(String, String)> {
    let platform = aiden_git::executable::ExecPlatform::current();
    without_aiden_credentials(aiden_git::env::agent_command_environment(env, platform)).into_iter().collect()
}

/// `env` as an agent's command gets it, whichever host built it: with the settings that keep it from
/// waiting for a keyboard (`NON_INTERACTIVE_SHELL_ENV`).
pub fn non_interactive_env(env: &[(String, String)]) -> Vec<(String, String)> {
    with_non_interactive_defaults(env.iter().cloned().collect()).into_iter().collect()
}

/// The environment of a shell command that an agent runs (`agentShellCommandEnvironment()`):
/// [`agent_program_env`] with the settings that keep a command from waiting for a keyboard.
pub fn agent_run_command_env(env: &EnvSnapshot) -> Vec<(String, String)> {
    aiden_git::env::agent_shell_command_environment(env, aiden_git::executable::ExecPlatform::current())
        .into_iter()
        .collect()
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

/// How a command's process group is looked at and signalled (`ProcessGroupProbe`).
pub trait GroupProbe: Send + Sync {
    /// `processGroupExists`.
    fn exists(&self, group: i32) -> bool {
        Pid::from_raw(group).is_some_and(group_exists)
    }
    /// `processGroupStillRuns`.
    fn still_runs(&self, group: i32) -> bool {
        process_group_still_runs(group)
    }
    /// Asks the group to end, or forces it.
    fn signal(&self, group: i32, force: bool) {
        if let Some(pid) = Pid::from_raw(group) {
            kill_process_group(pid, if force { Signal::KILL } else { Signal::TERM }).ok();
        }
    }
}

/// The real process table.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemGroupProbe;

impl GroupProbe for SystemGroupProbe {}

/// Releases a recorded group once its cleanup is done; `Err` when its end could not be confirmed.
pub type ReleaseGroup = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// `recordGroup`: records the command's process group before the command may run.
pub type RecordGroup<'a> = &'a dyn Fn(i32) -> Result<ReleaseGroup, String>;

/// Which pipe a live shell chunk arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellOutputStream {
    Stdout,
    Stderr,
}

/// Live decoded stdout/stderr chunk callback (`onChunk` in `bounded-shell-command.ts`).
pub type OnShellOutputChunk<'a> = &'a dyn Fn(ShellOutputStream, &str);

/// The optional parts of [`run_bounded_shell_command_with`].
#[derive(Default, Clone, Copy)]
pub struct BoundedShellHooks<'a> {
    /// `releaseLeftoversAfterMs`; ignored with `record_group`.
    pub release_after: Option<Duration>,
    /// Holds the command behind stdin until its group is recorded; afterwards its leftovers are
    /// stopped and the record is released.
    pub record_group: Option<RecordGroup<'a>>,
    /// `groupProbe`.
    pub probe: Option<&'a dyn GroupProbe>,
    /// Live decoded stdout/stderr chunks as they arrive (capped at `max_output_bytes`).
    pub on_chunk: Option<OnShellOutputChunk<'a>>,
}

/// Why [`run_bounded_shell_command_with`] has no result.
#[derive(Debug, thiserror::Error)]
pub enum BoundedShellError {
    /// The shell could not start.
    #[error(transparent)]
    Spawn(#[from] SpawnError),
    /// The group could not be recorded (the command never ran) or released.
    #[error("{0}")]
    Interrupted(String),
}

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

/// Incremental UTF-8 stream decoder (`StringDecoder("utf8")`) so multi-byte code points split
/// across pipe reads are reassembled before reaching `on_chunk`.
#[derive(Default)]
struct StreamingUtf8Decoder {
    pending: Vec<u8>,
}

impl StreamingUtf8Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    out.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0
                        && let Ok(prefix) = std::str::from_utf8(&self.pending[..valid_up_to])
                    {
                        out.push_str(prefix);
                    }
                    if let Some(invalid_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        self.pending.drain(..valid_up_to + invalid_len);
                    } else {
                        self.pending.drain(..valid_up_to);
                        break;
                    }
                }
            }
        }
        out
    }

    fn flush(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let trailing = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&trailing).into_owned()
    }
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

struct Terminator<'a> {
    group: i32,
    probe: &'a dyn GroupProbe,
    requested_at: Option<Duration>,
    killed: bool,
}

impl Terminator<'_> {
    fn terminate(&mut self, now: Duration) {
        if self.requested_at.is_none() {
            self.requested_at = Some(now);
            self.probe.signal(self.group, false);
        }
    }

    fn tick(&mut self, now: Duration) {
        if let Some(at) = self.requested_at
            && !self.killed
            && now.saturating_sub(at) >= KILL_GRACE
        {
            self.killed = true;
            if self.probe.exists(self.group) {
                self.probe.signal(self.group, true);
            }
        }
    }

    fn requested(&self) -> bool {
        self.requested_at.is_some()
    }
}

/// One chunk the leftovers wrote after the command returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverChunk {
    /// Written to stderr rather than stdout.
    pub stderr: bool,
    /// The bytes.
    pub bytes: Vec<u8>,
}

struct LeftoverInner {
    inbox: std::sync::Mutex<Option<mpsc::Receiver<Event>>>,
    draining: std::sync::atomic::AtomicBool,
}

/// `leftoverOutput`: the output pipes the leftovers still write to. Nothing is lost before a
/// taker reads it; whoever takes the leftovers reads it with [`LeftoverOutput::read`], and an
/// untaken one is [`LeftoverOutput::resume`]d (drained) so the leftovers never block on it.
/// Clones share one stream.
#[derive(Clone)]
pub struct LeftoverOutput(Arc<LeftoverInner>);

impl LeftoverOutput {
    fn new(inbox: mpsc::Receiver<Event>) -> Self {
        Self(Arc::new(LeftoverInner {
            inbox: std::sync::Mutex::new(Some(inbox)),
            draining: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    /// The next chunk written within `timeout`; `None` when nothing came or the output closed.
    pub fn read(&self, timeout: Duration) -> Option<LeftoverChunk> {
        let guard = self.0.inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let inbox = guard.as_ref()?;
        // Only output events matter here; the few lifecycle events (one per pipe and the exit)
        // are skipped, so the wait stays bounded by a small multiple of `timeout`.
        loop {
            match inbox.recv_timeout(timeout) {
                Ok(Event::Out { stderr, bytes }) => return Some(LeftoverChunk { stderr, bytes }),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    /// The next chunk, waiting as long as the leftovers keep the output open; `None` only once it
    /// closed. A taker that keeps a job's output (its log) reads with this, so a quiet spell
    /// never ends the reading and a later burst never fills the pipe.
    pub fn next_chunk(&self) -> Option<LeftoverChunk> {
        let guard = self.0.inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let inbox = guard.as_ref()?;
        loop {
            match inbox.recv() {
                Ok(Event::Out { stderr, bytes }) => return Some(LeftoverChunk { stderr, bytes }),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    /// Keeps the output flowing with nobody reading it: everything written is discarded.
    pub fn resume(&self) {
        if self.0.draining.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let inbox = self.0.inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(inbox) = inbox {
            std::thread::spawn(move || while inbox.recv().is_ok() {});
        }
    }

    /// Whether [`LeftoverOutput::resume`] is draining it (TS `!isPaused()`).
    pub fn is_draining(&self) -> bool {
        self.0.draining.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// `processGroupStillRuns`: the group exists and has a member that is not a zombie. A `ps`
/// that fails or does not answer within 2 s counts as still running.
pub fn process_group_still_runs(group: i32) -> bool {
    let Some(pid) = Pid::from_raw(group) else { return false };
    if !group_exists(pid) {
        return false;
    }
    let mut ps = Command::new("ps");
    ps.args(["-A", "-o", "pgid=,stat="]);
    match aiden_core::run_bounded_command(&mut ps, Duration::from_millis(2_000), 16 * 1024 * 1024) {
        Ok(text) => text.lines().any(|line| {
            let mut fields = line.split_whitespace();
            fields.next().and_then(|pgid| pgid.parse::<i32>().ok()) == Some(group)
                && fields.next().is_some_and(|stat| !stat.starts_with('Z'))
        }),
        Err(_) => true,
    }
}

/// `runBoundedShellCommand`.
pub fn run_bounded_shell_command(options: &BoundedShellOptions) -> Result<BoundedShellResult, SpawnError> {
    run_bounded_shell_command_releasing(options, None).map(|(result, _)| result)
}

/// `runBoundedShellCommand` with `releaseLeftoversAfterMs`: when the shell has exited but
/// processes it started still hold its output `release_after` later (and nothing is stopping
/// the group), the command returns with `leftover_process_group` and the still-open output for
/// the caller to take over. Without it (or when nothing is left to hand over) leftovers holding
/// the output are stopped after the short drain.
pub fn run_bounded_shell_command_releasing(
    options: &BoundedShellOptions,
    release_after: Option<Duration>,
) -> Result<(BoundedShellResult, Option<LeftoverOutput>), SpawnError> {
    run_bounded_shell_command_with(options, BoundedShellHooks { release_after, ..BoundedShellHooks::default() })
        .map_err(|error| match error {
            BoundedShellError::Spawn(error) => error,
            // Only a recorded group can be interrupted, and nothing is recorded here.
            BoundedShellError::Interrupted(message) => SpawnError(std::io::Error::other(message)),
        })
}

/// `runBoundedShellCommand` with every option.
pub fn run_bounded_shell_command_with(
    options: &BoundedShellOptions,
    hooks: BoundedShellHooks<'_>,
) -> Result<(BoundedShellResult, Option<LeftoverOutput>), BoundedShellError> {
    let probe = hooks.probe.unwrap_or(&SystemGroupProbe);
    let release_after = if hooks.record_group.is_some() { None } else { hooks.release_after };
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Ok((BoundedShellResult { aborted: true, ..BoundedShellResult::default() }, None));
    }
    let mut command = Command::new("/bin/sh");
    command.arg("-c");
    if hooks.record_group.is_some() {
        // If Aiden crashes the pipe closes, and an unrecorded shell exits without running the
        // person's command, which is passed as an argument verbatim.
        command.args(["IFS= read -r ready && exec /bin/sh -c \"$1\" </dev/null", "aiden-check"]);
    }
    let piped_stdin = options.input.is_some() || hooks.record_group.is_some();
    command
        .arg(&options.command)
        .current_dir(&options.cwd)
        .env_clear()
        .envs(options.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(if piped_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let (mut child, _listed) = crate::running_groups::spawn_listed(&mut command).map_err(SpawnError)?;
    let group = Pid::from_child(&child).as_raw_nonzero().get();
    let (events, inbox) = mpsc::channel::<Event>();
    let mut stdin = child.stdin.take();
    if hooks.record_group.is_none()
        && let (Some(input), Some(mut stdin)) = (options.input.clone(), stdin.take())
    {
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
    let mut terminator = Terminator { group, probe, requested_at: None, killed: false };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut stdout_decoder = hooks.on_chunk.map(|_| StreamingUtf8Decoder::default());
    let mut stderr_decoder = hooks.on_chunk.map(|_| StreamingUtf8Decoder::default());
    let mut bytes = 0_usize;
    let mut result = BoundedShellResult::default();
    let mut open_pipes = 2_u8;
    let mut exited_at: Option<Duration> = None;
    let mut pipes_held = false;
    let mut released = false;
    let drain = release_after.unwrap_or(PIPE_DRAIN);
    // An abort that raced the listener's registration.
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        result.aborted = true;
        terminator.terminate(clock.monotonic());
    }

    // The command runs only once its group is recorded; a refused record closes its stdin.
    let mut release_record = None;
    let mut admission_error = None;
    if let Some(record) = hooks.record_group {
        match record(group) {
            Ok(release) => {
                release_record = Some(release);
                if !options.signal.as_ref().is_some_and(AbortSignal::aborted)
                    && let Some(stdin) = stdin.as_mut()
                {
                    stdin.write_all(b"run\n").ok();
                }
            }
            Err(message) => admission_error = Some(message),
        }
        drop(stdin.take());
    }

    // Once the drain has run out the loop stops waiting for EOF: a process
    // that left the group (setsid, a daemon) can hold the pipes forever and
    // no signal to the group reaches it. TS destroys the streams here.
    while exited_at.is_none() || (open_pipes > 0 && !pipes_held && !released) {
        let now = clock.monotonic();
        terminator.tick(now);
        let mut wake = deadline.saturating_sub(now).min(POLL);
        if let Some(at) = exited_at {
            wake = wake.min((at + drain).saturating_sub(now));
        }
        match inbox.recv_timeout(wake.max(Duration::from_millis(1))) {
            Ok(Event::Out { stderr: is_err, bytes: chunk }) => {
                let remaining = options.max_output_bytes.saturating_sub(bytes);
                let kept = &chunk[..chunk.len().min(remaining)];
                if is_err {
                    stderr.extend_from_slice(kept);
                    if let (Some(on_chunk), Some(decoder)) = (hooks.on_chunk, stderr_decoder.as_mut()) {
                        let decoded = decoder.push(kept);
                        if !decoded.is_empty() {
                            on_chunk(ShellOutputStream::Stderr, &decoded);
                        }
                    }
                } else {
                    stdout.extend_from_slice(kept);
                    if let (Some(on_chunk), Some(decoder)) = (hooks.on_chunk, stdout_decoder.as_mut()) {
                        let decoded = decoder.push(kept);
                        if !decoded.is_empty() {
                            on_chunk(ShellOutputStream::Stdout, &decoded);
                        }
                    }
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
            && !released
            && now.saturating_sub(at) >= drain
        {
            if release_after.is_some() && !terminator.requested() && probe.exists(group) {
                released = true;
            } else {
                // Nothing left in the group to hand over (or a timeout, the cap or an abort is
                // already stopping it): stop it as without a caller.
                pipes_held = true;
                terminator.terminate(now);
            }
        }
    }
    if let (Some(signal), Some(id)) = (options.signal.as_ref(), listener) {
        signal.remove_listener(id);
    }

    if released {
        let capped = result.output_limit_exceeded;
        result.stdout = decode_capped_utf8(&stdout, capped);
        result.stderr = decode_capped_utf8(&stderr, capped);
        result.leftover_process_group = Some(group);
        return Ok((result, Some(LeftoverOutput::new(inbox))));
    }
    if hooks.record_group.is_some() && probe.exists(group) {
        terminator.terminate(clock.monotonic());
    }
    // Wait for the group's cleanup once anything asked it to stop.
    let mut stop_confirmed = true;
    if terminator.requested() {
        loop {
            let now = clock.monotonic();
            terminator.tick(now);
            if !probe.exists(group) {
                break;
            }
            // After SIGKILL only zombies may be left in the group, for as long as nobody reaps
            // them: they do not count as running, so the window is for a group that does.
            if terminator.killed {
                if !probe.still_runs(group) {
                    break;
                }
                if now.saturating_sub(terminator.requested_at.unwrap_or(now)) >= KILL_GRACE + CLEANUP_CONFIRM {
                    stop_confirmed = false;
                    break;
                }
            }
            match inbox.recv_timeout(POLL) {
                // The readers and the waiter are gone; keep the pace without them.
                Err(RecvTimeoutError::Disconnected) => std::thread::park_timeout(POLL),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
    let released_record = release_record.map_or(Ok(()), |release| release());
    if let Some(message) = admission_error {
        return Err(BoundedShellError::Interrupted(message));
    }
    released_record.map_err(BoundedShellError::Interrupted)?;
    // Readers still blocked on a pipe held by a process outside the group
    // exit on their next send instead of queueing output nobody reads.
    drop(inbox);
    if let Some(on_chunk) = hooks.on_chunk {
        if let Some(decoder) = stdout_decoder.as_mut() {
            let trailing = decoder.flush();
            if !trailing.is_empty() {
                on_chunk(ShellOutputStream::Stdout, &trailing);
            }
        }
        if let Some(decoder) = stderr_decoder.as_mut() {
            let trailing = decoder.flush();
            if !trailing.is_empty() {
                on_chunk(ShellOutputStream::Stderr, &trailing);
            }
        }
    }
    let capped = result.output_limit_exceeded;
    result.stdout = decode_capped_utf8(&stdout, capped);
    result.stderr = decode_capped_utf8(&stderr, capped);
    result.background_stopped =
        pipes_held && stop_confirmed && !result.timed_out && !result.output_limit_exceeded && !result.aborted;
    if !pipes_held && !terminator.requested() && probe.exists(group) {
        result.leftover_process_group = Some(group);
    }
    Ok((result, None))
}
