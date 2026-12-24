//! One app's terminals in the PTY helper: the running shells no pane shows, the ones an earlier
//! app handed over, and what becomes of them all when this app ends.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use super::{DetachedPty, LocalPty};
use crate::helper::client::pause;
use crate::helper::{Adoption, Config, PtyHelper};
use crate::sessions::{WORKSPACE_EXIT_TIMEOUT, WorkspaceSessions};

/// A helper too busy to answer keeps the shells until its ticket expires, so it is asked again.
const ADOPTION_ROUNDS: u32 = 5;
const ADOPTION_PAUSE: Duration = Duration::from_secs(1);

/// The part of a quit that waits, for a thread of its own.
pub type EndTerminals = Box<dyn FnOnce() + Send>;

#[derive(Debug, Default)]
pub struct Hosting {
    helper: Option<Arc<PtyHelper>>,
    detached: Vec<DetachedPty>,
    /// The earlier app's shells, once they are taken over.
    adopting: Option<Receiver<Vec<DetachedPty>>>,
}

impl Hosting {
    /// Runs new shells in the helper from now on, and takes over the shells of the app that
    /// restarted into this one in the background. `wake` is called when that is done.
    pub fn start(
        &mut self,
        config: Config,
        clock: Arc<dyn Clock>,
        sessions: WorkspaceSessions,
        wake: impl FnOnce() + Send + 'static,
    ) {
        let helper = Arc::new(PtyHelper::new(config, clock));
        self.helper = Some(Arc::clone(&helper));
        if !helper.has_leftovers() {
            return;
        }
        let (tx, adopted) = channel();
        let adopting = move || {
            // Nobody listens once the app is quitting, which ends the helper.
            drop(tx.send(adopt(&helper, &sessions)));
            wake();
        };
        if std::thread::Builder::new().name("aiden-terminal-adopt".to_owned()).spawn(adopting).is_ok() {
            self.adopting = Some(adopted);
        }
    }

    pub fn helper(&self) -> Option<&Arc<PtyHelper>> {
        self.helper.as_ref()
    }

    /// The workspaces with a running shell no pane shows.
    pub fn workspaces(&self) -> impl Iterator<Item = &str> {
        self.detached.iter().filter(|shell| shell.is_running()).map(|shell| shell.workspace_id.as_str())
    }

    /// Picks up the earlier app's shells. Returns whether there are new ones.
    pub fn take_adopted(&mut self) -> bool {
        let Some(adopted) = self.adopting.as_ref().and_then(|adopting| adopting.try_recv().ok()) else { return false };
        self.adopting = None;
        self.detached.extend(adopted);
        true
    }

    /// Takes panes down. Shells that can run without one stay; the others end.
    pub fn detach(&mut self, panes: impl IntoIterator<Item = LocalPty>) {
        self.detached.extend(panes.into_iter().filter_map(LocalPty::detach));
    }

    /// At most `limit` of the workspace's shells, for panes to show again. Those that exited
    /// meanwhile are forgotten (`listForWorkspace` lists only running ones).
    pub fn take(&mut self, workspace_id: &str, limit: usize, sessions: &WorkspaceSessions) -> Vec<DetachedPty> {
        let (mut running, exited): (Vec<_>, Vec<_>) =
            self.of_workspace(workspace_id).into_iter().partition(DetachedPty::is_running);
        exited.into_iter().for_each(|shell| shell.close(sessions));
        let rest = running.split_off(limit.min(running.len()));
        self.detached.extend(rest);
        running
    }

    fn of_workspace(&mut self, workspace_id: &str) -> Vec<DetachedPty> {
        self.detached.extract_if(.., |shell| shell.workspace_id == workspace_id).collect()
    }

    /// Ends the workspace's shells that no pane shows.
    pub fn close(&mut self, workspace_id: &str, sessions: &WorkspaceSessions) {
        for shell in self.of_workspace(workspace_id) {
            shell.close(sessions);
        }
    }

    /// Ends every shell, or with `restarting` leaves the helper's to the next app. All of it waits,
    /// so it is left to the caller's thread for that.
    pub fn shut_down(&mut self, panes: Vec<LocalPty>, restarting: bool, sessions: &WorkspaceSessions) -> EndTerminals {
        let mut hosting = std::mem::take(self);
        let sessions = sessions.clone();
        Box::new(move || {
            let clock = SystemClock::new();
            let deadline = clock.monotonic() + WORKSPACE_EXIT_TIMEOUT;
            if restarting {
                hosting.detach(panes);
                hosting.hand_over();
            } else {
                drop(panes);
                if let Some(helper) = &hosting.helper {
                    helper.shutdown();
                }
            }
            // What the helper did not run was hung up with its pane.
            if !sessions.wait_for_exits(deadline.saturating_sub(clock.monotonic())) {
                eprintln!("aiden: a terminal did not close before Aiden quit");
            }
        })
    }

    fn hand_over(self) {
        let Self { helper: Some(helper), detached, adopting } = self else { return };
        // The earlier app's shells, if this one never got to them.
        let adopted = adopting.and_then(|adopting| adopting.recv().ok()).unwrap_or_default();
        let handed = detached.into_iter().chain(adopted).filter_map(DetachedPty::settle).collect();
        match helper.prepare_handoff(handed) {
            Ok(_) => helper.release(),
            Err(error) => {
                eprintln!("aiden: terminals could not be kept for the restart: {error}");
                helper.shutdown();
            }
        }
    }
}

/// Takes over what the last app handed on, or ends what it left behind.
fn adopt(helper: &Arc<PtyHelper>, sessions: &WorkspaceSessions) -> Vec<DetachedPty> {
    let handed = 'adopted: {
        for _ in 0..ADOPTION_ROUNDS {
            match helper.adopt() {
                Adoption::Adopted(handed) => break 'adopted handed,
                Adoption::Nothing => break,
                Adoption::NotYet => pause(ADOPTION_PAUSE),
            }
        }
        return Vec::new();
    };
    let processes = helper.list(None).unwrap_or_default();
    let mut adopted = Vec::new();
    for session in handed {
        let Some(process) = processes.iter().find(|process| process.id == session.id) else { continue };
        if let Some(pid) = process.pid {
            sessions.track(&process.group_id, pid);
        }
        adopted.push(DetachedPty::handed(Arc::clone(helper), session, process));
    }
    adopted
}
