//! A bounded subprocess: cleared environment, no stdin, per-stream output caps, a time limit on
//! the injected clock, and its whole process group terminated on cancel, timeout or overflow
//! (SIGTERM, then SIGKILL after a grace period, like `createProcessGroupTerminator`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_core::Clock;

use crate::cancel::{CancelToken, cancelled};
use crate::env::Environment;

/// How often a running process is checked for cancellation and its time limit.
const POLL: Duration = Duration::from_millis(10);

/// Limits for one process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessLimits {
    /// Wall-clock limit, measured on the injected clock.
    pub timeout_ms: u64,
    /// Bytes kept per stream; more ends the process with [`ProcessEnd::OutputLimit`].
    pub max_buffer_bytes: usize,
    /// A reviewed pre-push proxy marks this file when the hook phase completed
    /// (`prePushHookTimeoutMs` then yields to the transport's own limit).
    pub hook_completed_path: Option<PathBuf>,
    /// Wall-clock limit of the hook phase when [`Self::hook_completed_path`] is set.
    pub hook_timeout_ms: u64,
}

impl ProcessLimits {
    /// Read-only limits.
    pub fn new(timeout_ms: u64, max_buffer_bytes: usize) -> Self {
        Self { timeout_ms, max_buffer_bytes, hook_completed_path: None, hook_timeout_ms: 0 }
    }
}

/// How a process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessEnd {
    /// It exited on its own (`code` is `None` when a signal ended it).
    Exited {
        /// The exit code.
        code: Option<i32>,
        /// Captured stdout.
        stdout: Vec<u8>,
        /// Captured stderr.
        stderr: Vec<u8>,
    },
    /// The token was cancelled.
    Aborted,
    /// The time limit passed.
    TimedOut,
    /// A stream passed its byte cap (`stdout`/`stderr` hold what was kept).
    OutputLimit {
        /// Captured stdout up to the cap.
        stdout: Vec<u8>,
        /// Captured stderr up to the cap.
        stderr: Vec<u8>,
    },
    /// It could not be started.
    SpawnFailed(String),
}

enum Chunk {
    Out(Vec<u8>),
    Err(Vec<u8>),
    Done,
}

fn reader(mut stream: impl Read + Send + 'static, tx: mpsc::Sender<Chunk>, stdout: bool) {
    let spawned = std::thread::Builder::new().name("aiden-git-reader".to_owned()).spawn(move || {
        let mut buffer = [0_u8; 8_192];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let bytes = buffer[..n].to_vec();
                    let chunk = if stdout { Chunk::Out(bytes) } else { Chunk::Err(bytes) };
                    if tx.send(chunk).is_err() {
                        return;
                    }
                }
            }
        }
        let _ignored = tx.send(Chunk::Done);
    });
    drop(spawned);
}

/// Wait `duration` without `thread::sleep` (which the workspace reserves for the clock seam).
pub fn pause(duration: Duration) {
    let (_keep, idle) = mpsc::channel::<()>();
    let _ignored = idle.recv_timeout(duration);
}

/// `KILL_GRACE_MS`: how long a terminated group has between SIGTERM and SIGKILL.
pub const KILL_GRACE: Duration = Duration::from_millis(750);
/// `POLL_MS` of `createProcessGroupTerminator`.
const GROUP_POLL: Duration = Duration::from_millis(25);
/// `KILL_CONFIRM_MS`: how long a SIGKILLed group is watched before giving up on it.
const KILL_CONFIRM: Duration = Duration::from_millis(2_000);

/// Send `signal` (`TERM`, `KILL`, or `0` to probe) to the process group `pgid`; whether it
/// reached at least one process.
#[cfg(unix)]
fn signal_group(pgid: u32, signal: &str) -> bool {
    let pgid = pgid.to_string();
    Command::new("/bin/sh")
        .args(["-c", "kill -\"$1\" -\"$2\" 2>/dev/null", "sh", signal, pgid.as_str()])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status_locked()
        .is_ok_and(|status| status.success())
}

/// Whether any process of `child`'s group still exists. The leader is reaped first so its zombie
/// does not count.
#[cfg(unix)]
fn group_alive(child: &mut Child) -> bool {
    let _ignored = child.try_wait();
    signal_group(child.id(), "0")
}

/// `createProcessGroupTerminator.terminate`: SIGTERM the group `child` leads (it was started in
/// its own group) so Git and its hooks can remove their lock files, SIGKILL whatever is left after
/// [`KILL_GRACE`], and return once the group is gone (or [`KILL_CONFIRM`] passed).
fn terminate_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pgid = child.id();
        if signal_group(pgid, "TERM") {
            let polls = KILL_GRACE.as_millis() / GROUP_POLL.as_millis();
            for _ in 0..polls {
                if !group_alive(child) {
                    let _ignored = child.wait();
                    return;
                }
                pause(GROUP_POLL);
            }
            if group_alive(child) {
                let _ignored = signal_group(pgid, "KILL");
                let polls = KILL_CONFIRM.as_millis() / GROUP_POLL.as_millis();
                for _ in 0..polls {
                    if !group_alive(child) {
                        break;
                    }
                    pause(GROUP_POLL);
                }
            }
        }
    }
    let _ignored = child.kill();
    let _ignored = child.wait();
}

/// `fs.mkdtemp(path.join(os.tmpdir(), prefix))`: a new folder that did not exist before (never
/// one planted in advance), private to this user (mode 0700), with an unpredictable name.
pub fn create_private_temp_dir(prefix: &str) -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    let mut last_error = None;
    for _ in 0..64 {
        let mut random = [0_u8; 12];
        let filled = std::fs::File::open("/dev/urandom").and_then(|mut source| source.read_exact(&mut random));
        let suffix = if filled.is_ok() {
            random.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        } else {
            format!("{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
        };
        let candidate = base.join(format!("{prefix}{suffix}"));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => last_error = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::Error::other("no unused temporary folder name")))
}

/// Create `path` (which must not exist yet) with `mode`, or truncate it when it exists, the way
/// `fs.writeFile(path, contents, { mode })` does.
pub fn write_file_with_mode(path: &Path, contents: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)?.write_all(contents)
}

fn append(target: &mut Vec<u8>, bytes: &[u8], cap: usize) -> bool {
    let remaining = cap.saturating_sub(target.len());
    if bytes.len() > remaining {
        target.extend_from_slice(&bytes[..remaining]);
        return false;
    }
    target.extend_from_slice(bytes);
    true
}

/// A finished process with the details Node's `close` event carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutcome {
    /// How it ended.
    pub end: ProcessEnd,
    /// The signal that ended it, when [`ProcessEnd::Exited`] has no code.
    pub signal: Option<i32>,
    /// The time limit that was active when it ended (`activeTimeoutMs`): the hook budget during a
    /// reviewed pre-push hook, the command's own limit otherwise.
    pub active_timeout_ms: u64,
}

/// The POSIX name of `signal` (`SIGKILL`), as Node reports it.
pub fn signal_name(signal: i32) -> String {
    let common = match signal {
        1 => Some("SIGHUP"),
        2 => Some("SIGINT"),
        3 => Some("SIGQUIT"),
        4 => Some("SIGILL"),
        5 => Some("SIGTRAP"),
        6 => Some("SIGABRT"),
        8 => Some("SIGFPE"),
        9 => Some("SIGKILL"),
        11 => Some("SIGSEGV"),
        13 => Some("SIGPIPE"),
        14 => Some("SIGALRM"),
        15 => Some("SIGTERM"),
        _ => None,
    };
    let platform = if cfg!(target_os = "macos") {
        match signal {
            7 => Some("SIGEMT"),
            10 => Some("SIGBUS"),
            12 => Some("SIGSYS"),
            30 => Some("SIGUSR1"),
            31 => Some("SIGUSR2"),
            _ => None,
        }
    } else {
        match signal {
            7 => Some("SIGBUS"),
            10 => Some("SIGUSR1"),
            12 => Some("SIGUSR2"),
            _ => None,
        }
    };
    common.or(platform).map_or_else(|| format!("SIG{signal}"), str::to_owned)
}

/// Run `program` to completion within `limits`.
pub fn run_process(
    program: &str,
    args: &[&str],
    cwd: &Path,
    env: &Environment,
    limits: ProcessLimits,
    cancel: Option<&CancelToken>,
    clock: &dyn Clock,
) -> ProcessEnd {
    run_process_detailed(program, args, cwd, env, limits, cancel, clock).end
}

/// [`run_process`] with the ending signal and the time limit that was active.
pub fn run_process_detailed(
    program: &str,
    args: &[&str],
    cwd: &Path,
    env: &Environment,
    limits: ProcessLimits,
    cancel: Option<&CancelToken>,
    clock: &dyn Clock,
) -> ProcessOutcome {
    let initial_limit = if limits.hook_completed_path.is_some() { limits.hook_timeout_ms } else { limits.timeout_ms };
    let outcome = |end: ProcessEnd, active_timeout_ms: u64| ProcessOutcome { end, signal: None, active_timeout_ms };
    if cancelled(cancel) {
        return outcome(ProcessEnd::Aborted, initial_limit);
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = match aiden_core::spawn_lock::spawn(&mut command) {
        Ok(child) => child,
        Err(error) => return outcome(ProcessEnd::SpawnFailed(error.to_string()), initial_limit),
    };
    let started = clock.monotonic();
    // `armTimeout` restarts the timer: the hook phase has its own budget, and the transport's
    // budget starts when the hook completes.
    let mut phase_started = started;
    let mut hook_phase = limits.hook_completed_path.is_some();
    let (tx, rx) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        reader(stdout, tx.clone(), true);
    } else {
        let _ignored = tx.send(Chunk::Done);
    }
    if let Some(stderr) = child.stderr.take() {
        reader(stderr, tx.clone(), false);
    } else {
        let _ignored = tx.send(Chunk::Done);
    }
    drop(tx);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut open_streams = 2;
    loop {
        let limit = if hook_phase { limits.hook_timeout_ms } else { limits.timeout_ms };
        if cancelled(cancel) {
            terminate_group(&mut child);
            return outcome(ProcessEnd::Aborted, limit);
        }
        if hook_phase && limits.hook_completed_path.as_ref().is_some_and(|path| path.exists()) {
            hook_phase = false;
            phase_started = clock.monotonic();
        }
        let limit = if hook_phase { limits.hook_timeout_ms } else { limits.timeout_ms };
        if clock.monotonic().saturating_sub(phase_started) >= Duration::from_millis(limit) {
            terminate_group(&mut child);
            return outcome(ProcessEnd::TimedOut, limit);
        }
        if open_streams == 0 {
            match child.try_wait() {
                Ok(Some(status)) => {
                    #[cfg(unix)]
                    let signal = {
                        use std::os::unix::process::ExitStatusExt;
                        status.signal()
                    };
                    #[cfg(not(unix))]
                    let signal = None;
                    return ProcessOutcome {
                        end: ProcessEnd::Exited { code: status.code(), stdout, stderr },
                        signal,
                        active_timeout_ms: limit,
                    };
                }
                Ok(None) => pause(POLL),
                Err(error) => {
                    terminate_group(&mut child);
                    return outcome(ProcessEnd::SpawnFailed(error.to_string()), limit);
                }
            }
            continue;
        }
        match rx.recv_timeout(POLL) {
            Ok(Chunk::Out(bytes)) => {
                if !append(&mut stdout, &bytes, limits.max_buffer_bytes) {
                    terminate_group(&mut child);
                    return outcome(ProcessEnd::OutputLimit { stdout, stderr }, limit);
                }
            }
            Ok(Chunk::Err(bytes)) => {
                if !append(&mut stderr, &bytes, limits.max_buffer_bytes) {
                    terminate_group(&mut child);
                    return outcome(ProcessEnd::OutputLimit { stdout, stderr }, limit);
                }
            }
            Ok(Chunk::Done) => open_streams -= 1,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => open_streams = 0,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn private_temp_folders_are_fresh_and_owner_only() {
        let first = create_private_temp_dir("aiden-runner-test-").unwrap();
        let second = create_private_temp_dir("aiden-runner-test-").unwrap();
        assert_ne!(first, second);
        let mode = std::fs::metadata(&first).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let message = first.join("message");
        write_file_with_mode(&message, b"one\n", 0o600).unwrap();
        assert_eq!(std::fs::metadata(&message).unwrap().permissions().mode() & 0o777, 0o600);
        write_file_with_mode(&message, b"two\n", 0o600).unwrap();
        assert_eq!(std::fs::read_to_string(&message).unwrap(), "two\n");
        std::fs::remove_dir_all(&first).unwrap();
        std::fs::remove_dir_all(&second).unwrap();
    }
}
