//! One process-wide lock shared by listener creation and process spawns.
//!
//! On macOS `socket()` has no `SOCK_CLOEXEC`: the standard library creates the socket and then
//! sets `FD_CLOEXEC`, and a `fork`/`exec` on another thread in that window inherits the listening
//! socket into the child. A long-lived child (an MCP stdio server) would then hold the OAuth
//! loopback port and could accept the callback. Node avoids this with
//! `POSIX_SPAWN_CLOEXEC_DEFAULT`; Rust's `std::process::Command` does not.
//!
//! Aiden closes the window instead: listeners are created (and the flag set) while holding this
//! lock, and every child spawn holds it too. A spawn therefore either happens before the listener
//! exists or after its close-on-exec flag is set, never in between.

use std::sync::{Mutex, PoisonError};

static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Run `operation` with no child spawn in flight and no listener being created.
pub fn with_spawn_lock<T>(operation: impl FnOnce() -> T) -> T {
    let _guard = SPAWN_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    operation()
}

/// Spawn `command` without inheriting a listener that is still being created.
pub fn spawn(command: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    with_spawn_lock(|| command.spawn())
}

/// `command.spawn()` under the spawn lock, for builder chains (`Command::new(..).arg(..).spawn_locked()`).
pub trait SpawnLocked {
    /// Spawn without inheriting a listener that is still being created.
    fn spawn_locked(&mut self) -> std::io::Result<std::process::Child>;
}

impl SpawnLocked for std::process::Command {
    fn spawn_locked(&mut self) -> std::io::Result<std::process::Child> {
        spawn(self)
    }
}
