//! A short command whose answer Aiden reads, such as a D-Bus probe: killed at a deadline and
//! refused past an output limit (Node's `execFile` with `timeout` and `maxBuffer`).

use std::io::Read;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::spawn_lock::SpawnLocked as _;

/// Why a [`run_bounded_command`] gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedCommandError {
    /// The program is not installed (`ENOENT`).
    NotInstalled,
    /// It could not start, timed out, wrote too much, or ended with an error.
    Failed,
}

/// What a [`bounded_output`] wrote and how it ended.
#[derive(Debug)]
pub struct BoundedOutput {
    /// `None` when it was stopped at the time or the output limit.
    pub status: Option<ExitStatus>,
    /// Its standard output, also what a stopped command had written.
    pub stdout: Vec<u8>,
    /// Its standard error, also what a stopped command had written.
    pub stderr: Vec<u8>,
}

impl BoundedOutput {
    /// Whether it ended by itself without an error.
    pub fn success(&self) -> bool {
        self.status.is_some_and(|status| status.success())
    }
}

const POLL: Duration = Duration::from_millis(5);
/// How long the readers have for what a stopped command left in its pipes.
const LEFTOVERS: Duration = Duration::from_millis(200);

type Written = Arc<Mutex<Vec<u8>>>;

fn take(written: &Written) -> Vec<u8> {
    std::mem::take(&mut *written.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Reads one output on its own thread and says whether it ended within its limit. A program that
/// handed the output on can leave it open after it was killed, so the thread is never joined: the
/// caller stops waiting and takes what there is.
fn read(from: Option<impl Read + Send + 'static>, max_output_bytes: u64, ended: Sender<bool>) -> Written {
    let written = Written::default();
    let into = Arc::clone(&written);
    std::thread::spawn(move || {
        let Some(mut from) = from else {
            ended.send(true).ok();
            return;
        };
        let mut chunk = [0u8; 8192];
        let within = loop {
            match from.read(&mut chunk) {
                Ok(0) => break true,
                Ok(read) => {
                    let mut into = into.lock().unwrap_or_else(PoisonError::into_inner);
                    into.extend_from_slice(&chunk[..read]);
                    if into.len() as u64 > max_output_bytes {
                        break false;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break false,
            }
        };
        ended.send(within).ok();
    });
    written
}

/// Waits for a command whose outputs are closed, so it is ending; `None` when it does not.
fn ending(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    // Nobody sends on this channel; it only waits.
    let (_open, tick) = channel::<()>();
    for _ in 0..=timeout.as_millis() / POLL.as_millis() {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                tick.recv_timeout(POLL).ok();
            }
            Err(_) => return None,
        }
    }
    None
}

fn run(command: &mut Command, timeout: Duration, max_output_bytes: u64) -> std::io::Result<BoundedOutput> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn_locked()?;
    let (ended, outputs) = channel();
    let stdout = read(child.stdout.take(), max_output_bytes, ended.clone());
    let stderr = read(child.stderr.take(), max_output_bytes, ended);
    let closed = (0..2).all(|_| matches!(outputs.recv_timeout(timeout), Ok(true)));
    // At most the same time again for a command that closed its outputs and goes on.
    let status = if closed { ending(&mut child, timeout) } else { None };
    if status.is_none() {
        // A child that already ended has nothing to kill; it is still reaped.
        child.kill().ok();
        child.wait().ok();
        while outputs.recv_timeout(LEFTOVERS).is_ok() {}
    }
    Ok(BoundedOutput { status, stdout: take(&stdout), stderr: take(&stderr) })
}

/// Runs `command` with no input and returns its standard output once it ends successfully.
pub fn run_bounded_command(
    command: &mut Command,
    timeout: Duration,
    max_output_bytes: u64,
) -> Result<String, BoundedCommandError> {
    let output = run(command.stderr(Stdio::null()), timeout, max_output_bytes).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            BoundedCommandError::NotInstalled
        } else {
            BoundedCommandError::Failed
        }
    })?;
    if output.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(BoundedCommandError::Failed)
    }
}

/// Runs `command` with no input and returns what it wrote and how it ended, also when it failed or
/// was stopped. `max_output_bytes` counts for each output.
///
/// # Errors
/// When the command could not start.
pub fn bounded_output(
    command: &mut Command,
    timeout: Duration,
    max_output_bytes: u64,
) -> std::io::Result<BoundedOutput> {
    run(command.stderr(Stdio::piped()), timeout, max_output_bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str, timeout_ms: u64, max: u64) -> Result<String, BoundedCommandError> {
        run_bounded_command(Command::new("/bin/sh").args(["-c", script]), Duration::from_millis(timeout_ms), max)
    }

    #[test]
    fn a_command_answers_within_its_deadline_and_output_limit() {
        assert_eq!(shell("printf hello", 10_000, 5), Ok("hello".to_owned()));
        assert_eq!(shell("printf 'too long'", 10_000, 5), Err(BoundedCommandError::Failed));
        assert_eq!(shell("exit 3", 10_000, 5), Err(BoundedCommandError::Failed));
        assert_eq!(shell("exec sleep 60", 50, 5), Err(BoundedCommandError::Failed));
        // It closed its output but never ends.
        assert_eq!(shell("exec sleep 60 >&-", 50, 5), Err(BoundedCommandError::Failed));
        assert_eq!(
            run_bounded_command(&mut Command::new("/nonexistent/aiden-probe"), Duration::from_secs(1), 5),
            Err(BoundedCommandError::NotInstalled)
        );
    }

    #[test]
    fn a_failed_or_stopped_command_keeps_what_it_wrote() {
        let run = |script: &str, timeout_ms| {
            let mut command = Command::new("/bin/sh");
            let output = bounded_output(command.args(["-c", script]), Duration::from_millis(timeout_ms), 8).unwrap();
            let text = |bytes| String::from_utf8(bytes).unwrap();
            (output.status.map(|status| status.code()), text(output.stdout), text(output.stderr))
        };
        assert_eq!(
            run("printf out; printf err >&2; exit 3", 10_000),
            (Some(Some(3)), "out".to_owned(), "err".to_owned())
        );
        assert_eq!(run("printf 'too much text' >&2; exec sleep 60", 10_000).0, None);
        // Its own child keeps the output open after it was killed.
        assert_eq!(run("printf sent >&2; sleep 5 & wait", 500), (None, String::new(), "sent".to_owned()));
        let missing = bounded_output(&mut Command::new("/nonexistent/aiden-probe"), Duration::from_secs(1), 5);
        assert_eq!(missing.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }
}
