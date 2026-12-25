//! `killOnExit` of `main/services/bounded-shell-command.ts`: the process groups of the shell
//! commands that run right now (agent commands and hooks), so a process that must exit at once
//! can take them along. Rust has no exit hook, so the exiting code calls
//! [`kill_running_groups`] or [`exit_with_running_groups`] itself; `aiden run` does, long-lived
//! hosts stop their turns instead.
//!
//! A command that returned is no longer listed, so a server it left in the background lives on.

use std::collections::BTreeSet;
use std::io;
use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rustix::process::{Pid, Signal, kill_process_group};

struct Running {
    groups: BTreeSet<i32>,
    /// The process is exiting: nothing new may start.
    exiting: bool,
}

static RUNNING: Mutex<Running> = Mutex::new(Running { groups: BTreeSet::new(), exiting: false });

impl Running {
    fn kill(&mut self) {
        self.exiting = true;
        for group in std::mem::take(&mut self.groups) {
            if let Some(pid) = Pid::from_raw(group) {
                kill_process_group(pid, Signal::KILL).ok();
            }
        }
    }
}

fn running() -> MutexGuard<'static, Running> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps one group listed until its command has settled.
#[derive(Debug)]
pub(crate) struct RunningGroup(i32);

impl Drop for RunningGroup {
    fn drop(&mut self) {
        running().groups.remove(&self.0);
    }
}

/// Starts `command`, the leader of its own group, and lists the group in the same step, so an exit
/// on another thread either sees the group or keeps it from starting.
pub(crate) fn spawn_listed(command: &mut Command) -> io::Result<(Child, RunningGroup)> {
    let mut running = running();
    if running.exiting {
        return Err(io::Error::other("Aiden is exiting."));
    }
    let child = aiden_core::spawn_lock::spawn(command)?;
    let group = Pid::from_child(&child).as_raw_nonzero().get();
    running.groups.insert(group);
    Ok((child, RunningGroup(group)))
}

/// Kills every running command's process group and refuses new ones. Only for a process that exits
/// right after this call.
pub fn kill_running_groups() {
    running().kill();
}

/// Ends the process with `code`, and every running command with it. No command returns to whoever
/// waits for it: they would go on with their work in the time that the exit takes.
pub fn exit_with_running_groups(code: i32) -> ! {
    // Held until the process is gone, and a command has to unlist its group before it returns.
    let mut running = running();
    running.kill();
    std::process::exit(code)
}
