//! One app's terminals in the PTY helper: the running shells no pane shows, the ones an earlier
//! app handed over, and what becomes of them all when this app ends.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use aiden_core::Clock;

use super::{DetachedPty, LocalPty};
use crate::helper::{Adoption, Config, PtyHelper};
use crate::sessions::WorkspaceSessions;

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
        self.detached.iter().map(|shell| shell.workspace_id.as_str())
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

    /// The workspace's shells, for panes to show again.
    pub fn take(&mut self, workspace_id: &str) -> Vec<DetachedPty> {
        self.detached.extract_if(.., |shell| shell.workspace_id == workspace_id).collect()
    }

    /// Ends the workspace's shells that no pane shows.
    pub fn close(&mut self, workspace_id: &str, sessions: &WorkspaceSessions) {
        for shell in self.take(workspace_id) {
            shell.close(sessions);
        }
    }

    /// Ends every shell, or with `restarting` leaves the helper's to the next app. Returns what is
    /// left to wait for.
    pub fn shut_down(&mut self, panes: Vec<LocalPty>, restarting: bool) -> Option<EndTerminals> {
        if restarting {
            self.detach(panes);
        } else {
            drop(panes);
        }
        let Self { helper, detached, adopting } = std::mem::take(self);
        let helper = helper?;
        if !restarting {
            return Some(Box::new(move || helper.shutdown()));
        }
        Some(Box::new(move || {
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
        }))
    }
}

/// Takes over what the last app handed on, or ends what it left behind.
fn adopt(helper: &Arc<PtyHelper>, sessions: &WorkspaceSessions) -> Vec<DetachedPty> {
    let Adoption::Adopted(handed) = helper.adopt() else { return Vec::new() };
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
