//! A short command whose answer Aiden reads, such as a D-Bus probe: killed at a deadline and
//! refused past an output limit (Node's `execFile` with `timeout` and `maxBuffer`).

use std::io::Read;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use crate::spawn_lock::SpawnLocked as _;

/// Why a [`run_bounded_command`] or a [`bounded_output`] gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedCommandError {
    /// The program is not installed (`ENOENT`).
    NotInstalled,
    /// It could not start, timed out, wrote too much, or ended with an error.
    Failed,
}

const POLL: Duration = Duration::from_millis(5);

fn stop(mut child: Child) -> BoundedCommandError {
    // A child that already ended has nothing to kill; it is still reaped.
    child.kill().ok();
    child.wait().ok();
    BoundedCommandError::Failed
}

/// Reads one output on its own thread. A program that handed the output on can keep it open after
/// it was killed, so the caller stops listening at its deadline and never joins the thread.
fn read(from: Option<impl Read + Send + 'static>, max_output_bytes: u64) -> Receiver<std::io::Result<Vec<u8>>> {
    let (done, answer) = channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = from.map_or(Ok(0), |from| from.take(max_output_bytes + 1).read_to_end(&mut bytes));
        done.send(read.map(|_| bytes)).ok();
    });
    answer
}

fn run(command: &mut Command, timeout: Duration, max_output_bytes: u64) -> Result<Output, BoundedCommandError> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn_locked().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            BoundedCommandError::NotInstalled
        } else {
            BoundedCommandError::Failed
        }
    })?;
    let (stdout, stderr) = (read(child.stdout.take(), max_output_bytes), read(child.stderr.take(), max_output_bytes));
    let Ok(Ok(stdout)) = stdout.recv_timeout(timeout) else { return Err(stop(child)) };
    if stdout.len() as u64 > max_output_bytes {
        return Err(stop(child));
    }
    let Ok(Ok(stderr)) = stderr.recv_timeout(timeout) else { return Err(stop(child)) };
    if stderr.len() as u64 > max_output_bytes {
        return Err(stop(child));
    }
    // Its outputs are closed, so it is ending: wait at most the same time again, on a channel nobody
    // sends on.
    let (_open, tick) = channel::<()>();
    for _ in 0..=timeout.as_millis() / POLL.as_millis() {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Output { status, stdout, stderr }),
            Ok(None) => {
                tick.recv_timeout(POLL).ok();
            }
            Err(_) => break,
        }
    }
    Err(stop(child))
}

/// Runs `command` with no input and returns its standard output once it ends successfully.
pub fn run_bounded_command(
    command: &mut Command,
    timeout: Duration,
    max_output_bytes: u64,
) -> Result<String, BoundedCommandError> {
    let output = run(command.stderr(Stdio::null()), timeout, max_output_bytes)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(BoundedCommandError::Failed)
    }
}

/// Runs `command` with no input and returns what it wrote and how it ended, also when it failed.
/// `max_output_bytes` counts for each output.
pub fn bounded_output(
    command: &mut Command,
    timeout: Duration,
    max_output_bytes: u64,
) -> Result<Output, BoundedCommandError> {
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
    fn a_failed_command_keeps_its_exit_code_and_both_outputs() {
        let run = |script: &str, timeout_ms| {
            bounded_output(Command::new("/bin/sh").args(["-c", script]), Duration::from_millis(timeout_ms), 8)
        };
        let output = run("printf out; printf err >&2; exit 3", 10_000).unwrap();
        assert_eq!((output.status.code(), &*output.stdout, &*output.stderr), (Some(3), &b"out"[..], &b"err"[..]));
        assert_eq!(run("printf 'too much text' >&2", 10_000).unwrap_err(), BoundedCommandError::Failed);
        // Its own child keeps the output open after it was killed.
        assert_eq!(run("sleep 5 & wait", 50).unwrap_err(), BoundedCommandError::Failed);
    }
}
