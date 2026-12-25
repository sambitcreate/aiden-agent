//! One process-wide lock shared by listener creation and process spawns.
//!
//! On macOS `socket()` has no `SOCK_CLOEXEC`: the standard library creates the socket and then
//! sets `FD_CLOEXEC`, and a `fork`/`exec` on another thread in that window inherits the listening
//! socket into the child. A long-lived child (an MCP stdio server) would then hold the OAuth
//! loopback port and could accept the callback. Node avoids this with
//! `POSIX_SPAWN_CLOEXEC_DEFAULT`; Rust's `std::process::Command` does not.
//!
//! Pipes have the same gap: `pipe()` makes both ends and then sets the flag. That goes for the pipes
//! a command is given for its input and output, and for the one a `fork` start reports a failed
//! `exec` on. A long-lived child that inherits the writing end of a short command's output keeps it
//! open, so whoever reads that output never sees its end. Socket pairs are no different.
//!
//! Aiden closes the window instead: listeners, socket pairs and pipes are created (and the flag
//! set) while holding this lock, and every child spawn holds it too. A spawn therefore either
//! happens before the descriptor exists or after its close-on-exec flag is set, never in between.
//!
//! The lock is held only while a program starts, never while it runs, and never across an `await`.
//! `std` commands use [`SpawnLocked`]. A `tokio` command starts when `spawn()`, `output()` or
//! `status()` is called, not when the future is polled, so
//! `with_spawn_lock(|| command.output()).await` is right. `cargo xtask hygiene` refuses other
//! starts and listeners in shipped code.

use std::net::{TcpListener, ToSocketAddrs};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Mutex, PoisonError};

static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Run `operation` with no child spawn in flight and no listener being created.
pub fn with_spawn_lock<T>(operation: impl FnOnce() -> T) -> T {
    let _guard = SPAWN_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    operation()
}

/// Spawn `command` without inheriting a descriptor that is still being created.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    with_spawn_lock(|| command.spawn())
}

/// A listener for an async runtime (`TcpListener::from_std(bind_nonblocking(address)?)`): binding
/// does not wait, so it can hold the lock. The runtime's own `bind` cannot, as it is a future. A host
/// name is looked up first, as that can take seconds.
pub fn bind_nonblocking(address: impl ToSocketAddrs) -> std::io::Result<TcpListener> {
    let addresses: Vec<_> = address.to_socket_addrs()?.collect();
    let listener = with_spawn_lock(|| TcpListener::bind(addresses.as_slice()))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// A start under the spawn lock, for builder chains (`Command::new(..).arg(..).spawn_locked()`).
pub trait SpawnLocked {
    /// Spawn without inheriting a descriptor that is still being created.
    fn spawn_locked(&mut self) -> std::io::Result<Child>;

    /// `Command::output` with the start under the lock: no input, and both outputs are read,
    /// whatever the command was given for them. A command with its own input uses
    /// [`Self::spawn_locked`] and `wait_with_output`.
    fn output_locked(&mut self) -> std::io::Result<Output>;

    /// `Command::status` with the start under the lock.
    fn status_locked(&mut self) -> std::io::Result<ExitStatus>;
}

impl SpawnLocked for Command {
    fn spawn_locked(&mut self) -> std::io::Result<Child> {
        spawn(self)
    }

    fn output_locked(&mut self) -> std::io::Result<Output> {
        spawn(self.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?.wait_with_output()
    }

    fn status_locked(&mut self) -> std::io::Result<ExitStatus> {
        spawn(self)?.wait()
    }
}
