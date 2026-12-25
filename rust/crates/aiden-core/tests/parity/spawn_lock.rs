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

fn long_lived() -> std::io::Result<Running> {
    let mut sleep = Command::new("/bin/sleep");
    sleep.arg("60").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    sleep.spawn_locked().map(Running)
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
        let long = long_lived().unwrap();
        match answer.recv_timeout(Duration::from_secs(20)) {
            Ok(output) => assert_eq!(output.unwrap().stdout, b"short\n"),
            Err(RecvTimeoutError::Timeout) => panic!("round {round}: the output stays open in the long-lived program"),
            Err(RecvTimeoutError::Disconnected) => panic!("round {round}: the reader ended"),
        }
        drop(long);
    }
}

/// Without the lock, the long-lived program keeps the port taken after its owner let it go: a sign-in
/// or the server could then not have it again.
#[test]
fn a_port_is_free_again_while_a_program_that_started_with_it_runs() {
    let hold = |port: u16| aiden_core::spawn_lock::bind_nonblocking(("127.0.0.1", port));
    for round in 0..2_000 {
        let together = Arc::new(Barrier::new(2));
        let barrier = Arc::clone(&together);
        let bound = std::thread::spawn(move || {
            barrier.wait();
            hold(0)
        });
        together.wait();
        let long = long_lived().unwrap();
        let listener = bound.join().unwrap().unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(hold(port).is_ok(), "round {round}: the long-lived program holds the port");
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

/// Looking a host name up can take seconds, which no start of a program may wait for.
#[test]
fn a_listeners_host_name_is_looked_up_before_the_lock() {
    struct SlowName;
    impl std::net::ToSocketAddrs for SlowName {
        type Iter = std::option::IntoIter<std::net::SocketAddr>;
        fn to_socket_addrs(&self) -> std::io::Result<Self::Iter> {
            let (started, start) = std::sync::mpsc::channel();
            std::thread::spawn(move || aiden_core::spawn_lock::with_spawn_lock(|| started.send(()).ok()));
            start.recv_timeout(std::time::Duration::from_secs(5)).map_err(std::io::Error::other)?;
            Ok(Some(([127, 0, 0, 1], 0).into()).into_iter())
        }
    }
    let listener = aiden_core::spawn_lock::bind_nonblocking(SlowName).expect("nothing holds the lock meanwhile");
    assert!(listener.local_addr().unwrap().ip().is_loopback());
}
