//! Programs that start at the same moment do not inherit each other's pipes. No TS twin: Node starts
//! programs with every descriptor closed (`POSIX_SPAWN_CLOEXEC_DEFAULT`).

use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;

/// Stops the long-lived program also when the test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// Without the lock, one start in a few hundred leaves the short command's output open in the
/// long-lived program, and its reader waits until that one ends.
#[test]
fn the_reader_of_a_short_command_sees_its_end_while_a_long_one_starts() {
    for round in 0..2_000 {
        let together = Arc::new(Barrier::new(2));
        let (done, answer) = channel();
        let barrier = Arc::clone(&together);
        std::thread::spawn(move || {
            barrier.wait();
            done.send(Command::new("/bin/echo").arg("short").output_locked()).ok();
        });
        together.wait();
        let long = Running(
            Command::new("/bin/sleep")
                .arg("60")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn_locked()
                .unwrap(),
        );
        match answer.recv_timeout(Duration::from_secs(20)) {
            Ok(output) => assert_eq!(output.unwrap().stdout, b"short\n"),
            Err(RecvTimeoutError::Timeout) => panic!("round {round}: the output stays open in the long-lived program"),
            Err(RecvTimeoutError::Disconnected) => panic!("round {round}: the reader ended"),
        }
        drop(long);
    }
}

#[test]
fn a_status_and_a_failed_start_keep_their_meaning() {
    assert_eq!(Command::new("/bin/sh").args(["-c", "exit 3"]).status_locked().unwrap().code(), Some(3));
    let output = Command::new("/bin/sh").args(["-c", "cat; echo no >&2; exit 4"]).output_locked().unwrap();
    assert_eq!((output.status.code(), &*output.stdout, &*output.stderr), (Some(4), &b""[..], &b"no\n"[..]));
    let missing = Command::new("/nonexistent/aiden-program").output_locked().unwrap_err();
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
}
