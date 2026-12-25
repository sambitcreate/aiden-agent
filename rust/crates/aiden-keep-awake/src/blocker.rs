//! The host power-save blockers: `prevent-app-suspension` on macOS through `caffeinate -i -w`
//! (the display can still sleep, and closing a Mac's lid still sleeps it unless it runs in
//! clamshell mode), and the desktop's inhibit service on Linux through `systemd-inhibit`
//! (best effort, as Electron's D-Bus request is). `FileBlocker` is the end-to-end test seam: it
//! records holds instead of stopping the machine from sleeping.
//!
//! Electron's blocker dies with the app. Ours is a child process, so each one is tied to Aiden's
//! life: `caffeinate -w <pid>` exits when Aiden does, and on Linux the inhibitor's command is a
//! `cat` reading a pipe only Aiden holds, so a crash (the kernel closes the pipe) ends the hold.
//! A normal release or drop kills the child.

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};

use crate::controller::KeepAwakeBlocker;
use aiden_core::spawn_lock::SpawnLocked as _;

/// `prevent-app-suspension`: hold the system awake while Aiden works.
pub struct PowerBlocker {
    next: u64,
    children: HashMap<u64, Child>,
}

impl PowerBlocker {
    /// The blocker for this host.
    pub fn new() -> Self {
        Self { next: 0, children: HashMap::new() }
    }
}

impl Default for PowerBlocker {
    fn default() -> Self {
        Self::new()
    }
}

impl KeepAwakeBlocker for PowerBlocker {
    fn start(&mut self) -> Result<u64, String> {
        let mut command = if cfg!(target_os = "macos") {
            let mut command = Command::new("/usr/bin/caffeinate");
            // `-i` prevents idle system sleep; `-w <pid>` ties the assertion to Aiden.
            command.args(["-i", "-w", &std::process::id().to_string()]);
            command
        } else if cfg!(target_os = "linux") {
            let mut command = Command::new("systemd-inhibit");
            command.args(["--what=idle", "--who=Aiden Agent", "--why=Aiden is working", "--mode=block", "cat"]);
            // The write end stays in `Child::stdin` (close-on-exec, so no other child inherits
            // it); when Aiden exits for any reason, `cat` reads EOF and the inhibitor ends.
            command.stdin(Stdio::piped());
            command
        } else {
            return Err("This computer can't keep itself awake.".to_owned());
        };
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let child = command.spawn_locked().map_err(|error| format!("keep-awake: {error}"))?;
        self.next += 1;
        let id = self.next;
        self.children.insert(id, child);
        Ok(id)
    }

    fn stop(&mut self, handle: u64) -> Result<(), String> {
        let Some(mut child) = self.children.remove(&handle) else { return Ok(()) };
        // The assertion ends when the child exits; a child that already exited is fine.
        drop(child.kill());
        drop(child.wait());
        Ok(())
    }
}

impl Drop for PowerBlocker {
    fn drop(&mut self) {
        for (_, mut child) in self.children.drain() {
            drop(child.kill());
            drop(child.wait());
        }
    }
}

/// Records `start <id>` and `stop <id>` lines in a file instead of holding the machine awake. The
/// desktop uses it only when `AIDEN_E2E_KEEP_AWAKE_LOG` names a profile (e2e tests).
pub struct FileBlocker {
    path: std::path::PathBuf,
    next: u64,
}

impl FileBlocker {
    /// A recorder writing to `path`.
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into(), next: 0 }
    }

    fn record(&self, line: &str) -> Result<(), String> {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|error| format!("keep-awake log: {error}"))?;
        writeln!(file, "{line}").map_err(|error| format!("keep-awake log: {error}"))
    }
}

impl KeepAwakeBlocker for FileBlocker {
    fn start(&mut self) -> Result<u64, String> {
        self.next += 1;
        self.record(&format!("start {}", self.next))?;
        Ok(self.next)
    }

    fn stop(&mut self, handle: u64) -> Result<(), String> {
        self.record(&format!("stop {handle}"))
    }
}
