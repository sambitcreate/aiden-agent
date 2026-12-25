//! A short command whose answer Aiden reads, such as a D-Bus probe: killed at a deadline and
//! refused past an output limit (Node's `execFile` with `timeout` and `maxBuffer`).

use std::io::Read as _;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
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

const POLL: Duration = Duration::from_millis(5);

fn stop(mut child: Child) -> BoundedCommandError {
    // A child that already ended has nothing to kill; it is still reaped.
    child.kill().ok();
    child.wait().ok();
    BoundedCommandError::Failed
}

/// Runs `command` with no input and returns its standard output once it ends successfully.
pub fn run_bounded_command(
    command: &mut Command,
    timeout: Duration,
    max_output_bytes: u64,
) -> Result<String, BoundedCommandError> {
    let mut child =
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn_locked().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                BoundedCommandError::NotInstalled
            } else {
                BoundedCommandError::Failed
            }
        })?;
    let Some(stdout) = child.stdout.take() else { return Err(stop(child)) };
    let (done, answer) = channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.take(max_output_bytes + 1).read_to_end(&mut bytes);
        // The caller stops listening after its deadline.
        done.send(read.map(|_| bytes)).ok();
    });
    let Ok(Ok(bytes)) = answer.recv_timeout(timeout) else { return Err(stop(child)) };
    if bytes.len() as u64 > max_output_bytes {
        return Err(stop(child));
    }
    // Its output is closed, so it is ending: wait at most the same time again, on a channel nobody
    // sends on.
    let (_open, tick) = channel::<()>();
    for _ in 0..=timeout.as_millis() / POLL.as_millis() {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Ok(Some(_)) => return Err(BoundedCommandError::Failed),
            Ok(None) => {
                tick.recv_timeout(POLL).ok();
            }
            Err(_) => break,
        }
    }
    Err(stop(child))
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
}
