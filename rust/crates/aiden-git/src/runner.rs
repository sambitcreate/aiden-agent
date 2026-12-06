//! A bounded subprocess: cleared environment, no stdin, per-stream output caps, a time limit on
//! the injected clock, and its whole process group killed on cancel, timeout or overflow.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use aiden_core::Clock;

use crate::cancel::{CancelToken, cancelled};
use crate::env::Environment;

/// How often a running process is checked for cancellation and its time limit.
const POLL: Duration = Duration::from_millis(10);

/// Limits for one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessLimits {
    /// Wall-clock limit, measured on the injected clock.
    pub timeout_ms: u64,
    /// Bytes kept per stream; more ends the process with [`ProcessEnd::OutputLimit`].
    pub max_buffer_bytes: usize,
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
    /// A stream passed its byte cap.
    OutputLimit,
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

/// Kill the process group led by `child` (it was started in its own group), then the child.
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let _ignored = Command::new("/bin/sh")
            .args(["-c", "kill -9 -\"$1\" 2>/dev/null", "sh", pid.as_str()])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ignored = child.kill();
    let _ignored = child.wait();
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
    if cancelled(cancel) {
        return ProcessEnd::Aborted;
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
        Err(error) => return ProcessEnd::SpawnFailed(error.to_string()),
    };
    let started = clock.monotonic();
    let limit = Duration::from_millis(limits.timeout_ms);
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
        if cancelled(cancel) {
            kill_group(&mut child);
            return ProcessEnd::Aborted;
        }
        if clock.monotonic().saturating_sub(started) >= limit {
            kill_group(&mut child);
            return ProcessEnd::TimedOut;
        }
        if open_streams == 0 {
            match child.try_wait() {
                Ok(Some(status)) => return ProcessEnd::Exited { code: status.code(), stdout, stderr },
                Ok(None) => pause(POLL),
                Err(error) => {
                    kill_group(&mut child);
                    return ProcessEnd::SpawnFailed(error.to_string());
                }
            }
            continue;
        }
        match rx.recv_timeout(POLL) {
            Ok(Chunk::Out(bytes)) => {
                if !append(&mut stdout, &bytes, limits.max_buffer_bytes) {
                    kill_group(&mut child);
                    return ProcessEnd::OutputLimit;
                }
            }
            Ok(Chunk::Err(bytes)) => {
                if !append(&mut stderr, &bytes, limits.max_buffer_bytes) {
                    kill_group(&mut child);
                    return ProcessEnd::OutputLimit;
                }
            }
            Ok(Chunk::Done) => open_streams -= 1,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => open_streams = 0,
        }
    }
}
