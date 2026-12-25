//! Which terminal shells ran in a workspace, so removing a managed worktree waits for them and
//! refuses while one of their jobs survives (`TerminalService.closeForWorkspaceAndWait`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

/// Sessions one window may have open at once.
pub const MAX_TERMINAL_SESSIONS: usize = 8;
/// How long a worktree removal waits for its shells to exit.
pub const WORKSPACE_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

const STILL_EXITING: &str = "A terminal process is still exiting. Wait for it to stop, then retry worktree removal.";
const UNVERIFIABLE: &str = "A terminal started without a verifiable process identity. Keep this worktree for manual \
                            inspection; Aiden cannot safely remove it in this session.";
/// Why a folder stays while nobody can tell what its terminals still run.
pub const AUDIT_FAILED: &str =
    "Aiden could not verify terminal jobs. Keep this worktree and try again after checking its processes.";
const JOB_RUNNING: &str = "A terminal job is still running. Stop it, then retry worktree removal.";

/// Refuses a session past [`MAX_TERMINAL_SESSIONS`] before anything starts.
pub fn admit_terminal_session(open: usize) -> Result<(), String> {
    if open >= MAX_TERMINAL_SESSIONS {
        return Err(format!("A maximum of {MAX_TERMINAL_SESSIONS} terminal sessions can be open at once."));
    }
    Ok(())
}

/// Whether any process still runs in the POSIX session led by this pid, background jobs included.
pub type SessionAudit = Arc<dyn Fn(u32) -> Result<bool, String> + Send + Sync>;

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Settles once a shell has exited.
#[derive(Debug, Default)]
pub struct ShellExit {
    exited: Mutex<bool>,
    changed: Condvar,
}

impl ShellExit {
    pub fn settle(&self) {
        *guard(&self.exited) = true;
        self.changed.notify_all();
    }

    pub fn is_settled(&self) -> bool {
        *guard(&self.exited)
    }

    /// Waits up to `timeout`. Returns whether the shell has exited.
    pub fn wait(&self, timeout: Duration) -> bool {
        let waited = self.changed.wait_timeout_while(guard(&self.exited), timeout, |exited| !*exited);
        *waited.unwrap_or_else(PoisonError::into_inner).0
    }
}

#[derive(Debug, Default)]
struct Ledger {
    /// Shell pids by workspace. The shell leads its session, and job-control background groups
    /// keep that session id even when the shell and PTY have gone.
    shells: HashMap<String, BTreeSet<u32>>,
    /// Shells told to exit that have not been seen to.
    exiting: HashMap<String, Vec<Arc<ShellExit>>>,
    unverifiable: HashSet<String>,
}

/// The terminal sessions of every workspace, shared with each session's threads.
#[derive(Clone)]
pub struct WorkspaceSessions {
    audit: SessionAudit,
    ledger: Arc<Mutex<Ledger>>,
}

impl std::fmt::Debug for WorkspaceSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceSessions").field("ledger", &self.ledger).finish_non_exhaustive()
    }
}

impl WorkspaceSessions {
    pub fn new(audit: SessionAudit) -> Self {
        Self { audit, ledger: Arc::default() }
    }

    /// Records a started shell. A pid that names no single process holds the workspace for good:
    /// there is no session to audit, and a retry has no new proof.
    pub fn track(&self, workspace_id: &str, shell_pid: u32) {
        let mut ledger = guard(&self.ledger);
        if shell_pid == 0 {
            ledger.unverifiable.insert(workspace_id.to_owned());
        } else {
            ledger.shells.entry(workspace_id.to_owned()).or_default().insert(shell_pid);
        }
    }

    /// After a shell exits, drops its session once it is verifiably empty, so a later reuse of the
    /// pid cannot block a removal. A surviving job, or an audit that fails, keeps it.
    pub fn forget_if_empty(&self, workspace_id: &str, shell_pid: u32) {
        if !matches!((self.audit)(shell_pid), Ok(false)) {
            return;
        }
        let mut ledger = guard(&self.ledger);
        if let Some(shells) = ledger.shells.get_mut(workspace_id) {
            shells.remove(&shell_pid);
            if shells.is_empty() {
                ledger.shells.remove(workspace_id);
            }
        }
    }

    /// A shell of this workspace was told to exit.
    pub fn exiting(&self, workspace_id: &str, exit: &Arc<ShellExit>) {
        guard(&self.ledger).exiting.entry(workspace_id.to_owned()).or_default().push(Arc::clone(exit));
    }

    /// Waits for every closed shell, whatever its workspace. Returns whether all of them exited.
    pub fn wait_for_exits(&self, timeout: Duration) -> bool {
        let exiting: Vec<_> = guard(&self.ledger).exiting.values().flatten().cloned().collect();
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + timeout;
        exiting.iter().all(|exit| exit.wait(deadline.saturating_sub(clock.monotonic())))
    }

    /// Waits for the workspace's closed shells and checks that none of their jobs survives. Close
    /// the sessions first.
    pub fn wait_for_workspace(&self, workspace_id: &str, timeout: Duration) -> Result<(), String> {
        let (unverifiable, exiting) = {
            let ledger = guard(&self.ledger);
            (ledger.unverifiable.contains(workspace_id), ledger.exiting.get(workspace_id).cloned().unwrap_or_default())
        };
        if unverifiable {
            return Err(UNVERIFIABLE.to_owned());
        }
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + timeout;
        for exit in &exiting {
            if !exit.wait(deadline.saturating_sub(clock.monotonic())) {
                return Err(STILL_EXITING.to_owned());
            }
        }
        let shells = {
            let mut ledger = guard(&self.ledger);
            if let Some(list) = ledger.exiting.get_mut(workspace_id) {
                list.retain(|exit| !exit.is_settled());
                if list.is_empty() {
                    ledger.exiting.remove(workspace_id);
                }
            }
            ledger.shells.get(workspace_id).cloned().unwrap_or_default()
        };
        for shell in &shells {
            match (self.audit)(*shell) {
                Ok(false) => {}
                Ok(true) => return Err(JOB_RUNNING.to_owned()),
                Err(_) => return Err(AUDIT_FAILED.to_owned()),
            }
        }
        guard(&self.ledger).shells.remove(workspace_id);
        Ok(())
    }
}
