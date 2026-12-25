//! Bounded child-process runner shared by the macOS Keychain and Linux Secret Service
//! authority transports (`runSecurity` in `bot-capability-keychain-anchor.ts` and the helper
//! spawn in `bot-capability-secret-service-anchor.ts`).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_core::{Clock, SystemClock};

use crate::capability::errors::BotCapabilityUnavailableError;

/// A bounded child-process invocation.
pub(crate) struct BoundedProcessRequest<'a> {
    /// Absolute executable path.
    pub program: &'a str,
    /// Arguments passed through argv.
    pub args: &'a [String],
    /// Value written to stdin and closed; never appended to argv.
    pub stdin: Option<&'a str>,
    /// Explicit child environment. `None` inherits the parent environment.
    pub environment: Option<&'a BTreeMap<String, String>>,
    /// Combined stdout+stderr byte bound.
    pub max_output_bytes: usize,
    /// Wall-clock budget for output and exit.
    pub timeout: Duration,
    /// Failure message used for spawn, timeout, and output-bound violations.
    pub failure_message: &'a str,
}

/// A completed child-process result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BoundedProcessOutput {
    /// Exit code, or `None` when the child was terminated by a signal.
    pub exit_code: Option<i32>,
    /// Captured stdout decoded as UTF-8.
    pub stdout: String,
    /// Captured stderr decoded as UTF-8.
    pub stderr: String,
}

enum Capture {
    Chunk { stdout: bool, bytes: Vec<u8> },
    Done,
    Overflow,
}

struct CapturedStream {
    stdout: bool,
    bytes: Vec<u8>,
}

/// Spawn `request.program`, bound its combined output and runtime, and capture both streams.
pub(crate) fn run_bounded_process(
    request: BoundedProcessRequest<'_>,
) -> Result<BoundedProcessOutput, BotCapabilityUnavailableError> {
    let fail = || BotCapabilityUnavailableError::with_message(request.failure_message);
    let mut command = Command::new(request.program);
    command.args(request.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(environment) = request.environment {
        command.env_clear();
        command.envs(environment);
    }
    let clock = SystemClock::new();
    let started = clock.monotonic();
    // One deadline for the whole call: output that keeps trickling in never extends it.
    let remaining = || request.timeout.saturating_sub(clock.monotonic().saturating_sub(started));
    let mut child = command.spawn_locked().map_err(|_| fail())?;
    let Some(stdout) = child.stdout.take() else {
        terminate(&mut child);
        return Err(fail());
    };
    let Some(stderr) = child.stderr.take() else {
        terminate(&mut child);
        return Err(fail());
    };
    let budget = Arc::new(AtomicUsize::new(0));
    let (sender, receiver) = mpsc::channel::<Capture>();
    capture_stream(stdout, true, Arc::clone(&budget), request.max_output_bytes, sender.clone());
    capture_stream(stderr, false, budget, request.max_output_bytes, sender.clone());
    drop(sender);
    if let Some(input) = request.stdin {
        let Some(mut pipe) = child.stdin.take() else {
            terminate(&mut child);
            return Err(fail());
        };
        if pipe.write_all(input.as_bytes()).is_err() {
            terminate(&mut child);
            return Err(fail());
        }
    } else {
        drop(child.stdin.take());
    }
    let mut captured =
        vec![CapturedStream { stdout: true, bytes: Vec::new() }, CapturedStream { stdout: false, bytes: Vec::new() }];
    let mut completed = 0usize;
    while completed < captured.len() {
        match receiver.recv_timeout(remaining()) {
            Ok(Capture::Chunk { stdout, bytes }) => {
                if let Some(stream) = captured.iter_mut().find(|stream| stream.stdout == stdout) {
                    stream.bytes.extend(bytes);
                }
            }
            Ok(Capture::Done) => completed += 1,
            Ok(Capture::Overflow) => {
                terminate(&mut child);
                return Err(fail());
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                terminate(&mut child);
                return Err(fail());
            }
        }
    }
    let Some(status) = wait_for_exit(&mut child, remaining()) else {
        terminate(&mut child);
        return Err(fail());
    };
    let mut stdout_bytes = Vec::new();
    let mut stderr_bytes = Vec::new();
    for stream in captured {
        if stream.stdout {
            stdout_bytes = stream.bytes;
        } else {
            stderr_bytes = stream.bytes;
        }
    }
    Ok(BoundedProcessOutput {
        exit_code: status.code(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

fn capture_stream<R: Read + Send + 'static>(
    mut stream: R,
    stdout: bool,
    budget: Arc<AtomicUsize>,
    max_output_bytes: usize,
    sender: Sender<Capture>,
) {
    thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => {
                    if sender.send(Capture::Done).is_err() {
                        return;
                    }
                    return;
                }
                Ok(read) => {
                    let chunk = buffer[..read].to_vec();
                    let total = budget.fetch_add(chunk.len(), Ordering::SeqCst) + chunk.len();
                    if total > max_output_bytes {
                        if sender.send(Capture::Overflow).is_err() {
                            return;
                        }
                        return;
                    }
                    if sender.send(Capture::Chunk { stdout, bytes: chunk }).is_err() {
                        return;
                    }
                }
                Err(_) => {
                    if sender.send(Capture::Done).is_err() {
                        return;
                    }
                    return;
                }
            }
        }
    });
}

fn wait_for_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    let pair = (Mutex::new(()), Condvar::new());
    let (lock, condition) = &pair;
    let slices = u64::try_from(timeout.as_millis().max(1)).unwrap_or(u64::MAX);
    let slice = Duration::from_millis(1);
    for _ in 0..slices {
        let guard = match lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let (guard, _) = match condition.wait_timeout(guard, slice) {
            Ok(waited) => waited,
            Err(poisoned) => poisoned.into_inner(),
        };
        drop(guard);
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
    }
    None
}

fn terminate(child: &mut Child) {
    if child.kill().is_err() {
        // The child already exited; nothing to terminate.
    }
    if child.wait().is_err() {
        // Reaping a child that already exited cannot fail meaningfully here.
    }
}
