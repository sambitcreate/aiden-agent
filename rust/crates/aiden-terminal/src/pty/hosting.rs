//! One app's terminals in the PTY helper: the running shells no pane shows, the ones an earlier
//! app handed over, and what becomes of them all when this app ends.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use super::{DetachedPty, LocalPty};
use crate::helper::client::pause;
use crate::helper::{Adoption, Config, HandedSession, PtyHelper};
use crate::sessions::{AUDIT_FAILED, WORKSPACE_EXIT_TIMEOUT, WorkspaceSessions};

/// A helper too busy to answer keeps the shells until its ticket expires, so it is asked again.
const ADOPTION_PAUSE: Duration = Duration::from_secs(1);

/// How long a quit tries to leave the shells to the next app. After that they can only be ended.
const HAND_OVER_LIMIT: Duration = Duration::from_secs(7);
/// How much of it goes into shells that are still being taken over from the last app.
const HAND_OVER_ARRIVALS: Duration = Duration::from_secs(3);

/// The part of a quit that waits, for a thread of its own.
pub type EndTerminals = Box<dyn FnOnce() + Send>;

/// The part of closing a workspace's shells that waits, at most this long.
pub type EndWorkspace = Box<dyn FnOnce(Duration) -> Result<(), String> + Send>;

/// How often a thread that closes a workspace asks whether its shells have all arrived.
const ARRIVAL_PAUSE: Duration = Duration::from_millis(50);

/// Tells the app that shells may have arrived.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct Hosting {
    helper: Option<Arc<PtyHelper>>,
    wake: Option<Wake>,
    detached: Vec<DetachedPty>,
    arriving: Vec<Arrival>,
}

/// Shells being looked up in the helper, which may take it a while to answer.
#[derive(Debug)]
struct Arrival {
    /// `None` for the earlier app's shells, of every workspace.
    workspace: Option<String>,
    /// Workspaces closed meanwhile. Their shells end as they arrive.
    closed: HashSet<String>,
    shells: Receiver<Vec<DetachedPty>>,
}

impl Arrival {
    fn may_bring(&self, workspace_id: &str) -> bool {
        self.workspace.as_deref().is_none_or(|workspace| workspace == workspace_id)
    }
}

impl std::fmt::Debug for Hosting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hosting")
            .field("helper", &self.helper)
            .field("detached", &self.detached)
            .field("arriving", &self.arriving)
            .finish_non_exhaustive()
    }
}

impl Hosting {
    /// Runs new shells in the helper from now on, and takes over the shells of the app that
    /// restarted into this one in the background. `wake` is called when shells have arrived.
    pub fn start(&mut self, config: Config, clock: Arc<dyn Clock>, sessions: &WorkspaceSessions, wake: Wake) {
        let helper = Arc::new(PtyHelper::new(config, clock));
        self.helper = Some(Arc::clone(&helper));
        self.wake = Some(wake);
        if helper.has_leftovers() {
            let sessions = sessions.clone();
            self.expect(None, HashSet::new(), move || adopt(&helper, &sessions));
        }
    }

    /// Looks shells up on a thread of their own; [`Self::take_arrived`] picks them up.
    fn expect(
        &mut self,
        workspace: Option<String>,
        closed: HashSet<String>,
        look_up: impl FnOnce() -> Vec<DetachedPty> + Send + 'static,
    ) {
        let (tx, shells) = channel();
        let wake = self.wake.clone();
        let looking = move || {
            // Nobody listens once the app is quitting, which ends the helper.
            drop(tx.send(look_up()));
            if let Some(wake) = wake {
                wake();
            }
        };
        if std::thread::Builder::new().name("aiden-terminal-adopt".to_owned()).spawn(looking).is_ok() {
            self.arriving.push(Arrival { workspace, closed, shells });
        }
    }

    pub fn helper(&self) -> Option<&Arc<PtyHelper>> {
        self.helper.as_ref()
    }

    /// The workspaces with a running shell no pane shows.
    pub fn workspaces(&self) -> impl Iterator<Item = &str> {
        self.detached.iter().filter(|shell| shell.is_running()).map(|shell| shell.workspace_id.as_str())
    }

    /// Whether the earlier app's shells are still being taken over. Until then any workspace may
    /// turn out to have some.
    pub fn is_adopting(&self) -> bool {
        self.arriving.iter().any(|arrival| arrival.workspace.is_none())
    }

    /// Whether shells of this workspace may still arrive.
    pub fn may_arrive(&self, workspace_id: &str) -> bool {
        self.arriving.iter().any(|arrival| arrival.may_bring(workspace_id))
    }

    /// Looks for shells of the workspace that the helper runs and no pane or list here has, such
    /// as one whose start was not answered in time (`listForWorkspace` asks the helper too).
    pub fn look(&mut self, workspace_id: &str, sessions: &WorkspaceSessions) {
        self.look_with(workspace_id, HashSet::new(), sessions);
    }

    fn look_with(&mut self, workspace_id: &str, closed: HashSet<String>, sessions: &WorkspaceSessions) {
        let Some(helper) = self.helper.clone().filter(|helper| helper.is_live()) else { return };
        if self.may_arrive(workspace_id) {
            return;
        }
        let (workspace, sessions) = (workspace_id.to_owned(), sessions.clone());
        self.expect(Some(workspace.clone()), closed, move || {
            strays(&helper, Some(&workspace), WORKSPACE_EXIT_TIMEOUT, &sessions).unwrap_or_default()
        });
    }

    /// Picks up shells that arrived. Returns whether there are any to show.
    pub fn take_arrived(&mut self, sessions: &WorkspaceSessions) -> bool {
        let mut arrived = false;
        for arrival in std::mem::take(&mut self.arriving) {
            match arrival.shells.try_recv() {
                Ok(shells) => arrived |= self.welcome(shells, &arrival.closed, sessions),
                Err(TryRecvError::Empty) => {
                    self.arriving.push(arrival);
                }
                Err(TryRecvError::Disconnected) => {}
            }
        }
        arrived
    }

    fn welcome(&mut self, shells: Vec<DetachedPty>, closed: &HashSet<String>, sessions: &WorkspaceSessions) -> bool {
        let (closed, open): (Vec<_>, Vec<_>) =
            shells.into_iter().partition(|shell| closed.contains(&shell.workspace_id));
        closed.into_iter().for_each(|shell| shell.close(sessions));
        let any = !open.is_empty();
        self.detached.extend(open);
        any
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

    /// Ends the workspace's shells that no pane shows, those still arriving too.
    pub fn close(&mut self, workspace_id: &str, sessions: &WorkspaceSessions) {
        self.close_known(workspace_id, sessions);
        self.look_with(workspace_id, HashSet::from([workspace_id.to_owned()]), sessions);
    }

    fn close_known(&mut self, workspace_id: &str, sessions: &WorkspaceSessions) {
        for shell in self.of_workspace(workspace_id) {
            shell.close(sessions);
        }
        for arrival in self.arriving.iter_mut().filter(|arrival| arrival.may_bring(workspace_id)) {
            arrival.closed.insert(workspace_id.to_owned());
        }
    }

    /// Ends the workspace's shells and waits until none of them, and none of their jobs, is left
    /// (`terminateDaemonWorkspacePtys`). Close its panes first.
    pub fn close_and_wait(&mut self, workspace_id: &str, sessions: &WorkspaceSessions) -> Result<(), String> {
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + WORKSPACE_EXIT_TIMEOUT;
        let left = || deadline.saturating_sub(clock.monotonic());
        self.close_known(workspace_id, sessions);
        let awaited: Vec<_> = self.arriving.extract_if(.., |arrival| arrival.may_bring(workspace_id)).collect();
        let mut missing = false;
        for arrival in awaited {
            match arrival.shells.recv_timeout(left()) {
                Ok(shells) => {
                    self.welcome(shells, &arrival.closed, sessions);
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.arriving.push(arrival);
                    missing = true;
                }
                Err(RecvTimeoutError::Disconnected) => {}
            }
        }
        if missing {
            return Err(AUDIT_FAILED.to_owned());
        }
        end_workspace(self.helper.as_ref(), workspace_id, left(), sessions)
    }

    /// [`Self::close_and_wait`] without the wait, for [`close_from_elsewhere`]. `None` while shells
    /// of the workspace may still arrive, which end as they do.
    pub fn close_to_wait(&mut self, workspace_id: &str, sessions: &WorkspaceSessions) -> Option<EndWorkspace> {
        self.close_known(workspace_id, sessions);
        if self.may_arrive(workspace_id) {
            return None;
        }
        let (helper, workspace, sessions) = (self.helper.clone(), workspace_id.to_owned(), sessions.clone());
        Some(Box::new(move |limit| end_workspace(helper.as_ref(), &workspace, limit, &sessions)))
    }

    /// Ends every shell, or with `restarting` leaves the helper's to the next app. All of it waits,
    /// so it is left to the caller's thread for that.
    pub fn shut_down(&mut self, panes: Vec<LocalPty>, restarting: bool, sessions: &WorkspaceSessions) -> EndTerminals {
        let mut hosting = std::mem::take(self);
        let sessions = sessions.clone();
        Box::new(move || {
            let clock = SystemClock::new();
            let deadline = clock.monotonic() + WORKSPACE_EXIT_TIMEOUT;
            let left = || deadline.saturating_sub(clock.monotonic());
            if restarting {
                hosting.detach(panes);
                hosting.hand_over(&sessions);
            } else {
                drop(panes);
                if let Some(helper) = &hosting.helper {
                    helper.shutdown();
                }
            }
            // What the helper did not run was hung up with its pane.
            if !sessions.wait_for_exits(left()) {
                eprintln!("aiden: a terminal did not close before Aiden quit");
            }
        })
    }

    /// Leaves the shells to the next app. The earlier app's, if this one never got to them, stay
    /// where they are: their ticket still holds.
    fn hand_over(mut self, sessions: &WorkspaceSessions) {
        let Some(helper) = self.helper.clone() else { return };
        helper.leave();
        let clock = SystemClock::new();
        let started = clock.monotonic();
        let left = |limit: Duration| (started + limit).saturating_sub(clock.monotonic());
        for arrival in std::mem::take(&mut self.arriving) {
            let shells = arrival.shells.recv_timeout(left(HAND_OVER_ARRIVALS)).unwrap_or_default();
            self.welcome(shells, &arrival.closed, sessions);
        }
        let mut handed: Vec<_> = self.detached.into_iter().filter_map(DetachedPty::settle).collect();
        handed.extend(helper.take_handed().unwrap_or_default());
        match helper.prepare_handoff(handed, left(HAND_OVER_LIMIT)) {
            Ok(_) => helper.release(),
            Err(error) => {
                eprintln!("aiden: terminals could not be kept for the restart: {error}");
                helper.shutdown();
            }
        }
    }
}

/// [`Hosting::close_and_wait`] on a thread of its own. `close` has the terminals' owner call
/// [`Hosting::close_to_wait`], and keep picking up what arrives in between.
///
/// # Errors
/// What `close` fails with, or why the shells are not known to have ended.
pub fn close_from_elsewhere(mut close: impl FnMut() -> Result<Option<EndWorkspace>, String>) -> Result<(), String> {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + WORKSPACE_EXIT_TIMEOUT;
    loop {
        let end = close()?;
        let left = deadline.saturating_sub(clock.monotonic());
        match end {
            Some(end) => return end(left),
            None if left.is_zero() => return Err(AUDIT_FAILED.to_owned()),
            None => pause(ARRIVAL_PAUSE.min(left)),
        }
    }
}

/// Ends what the helper alone knows of the workspace, and waits for its shells and their jobs.
fn end_workspace(
    helper: Option<&Arc<PtyHelper>>,
    workspace_id: &str,
    limit: Duration,
    sessions: &WorkspaceSessions,
) -> Result<(), String> {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + limit;
    if let Some(helper) = helper {
        let strays = strays(helper, Some(workspace_id), limit, sessions).map_err(|_| AUDIT_FAILED.to_owned())?;
        strays.into_iter().for_each(|shell| shell.close(sessions));
    }
    sessions.wait_for_workspace(workspace_id, deadline.saturating_sub(clock.monotonic()))
}

/// Running shells of the helper that nothing in this app knows of.
fn strays(
    helper: &Arc<PtyHelper>,
    workspace_id: Option<&str>,
    limit: Duration,
    sessions: &WorkspaceSessions,
) -> Result<Vec<DetachedPty>, crate::helper::HelperError> {
    let found = helper.strays(workspace_id, limit)?;
    // Nothing says what was saved of their output, or whether someone typed in them.
    let unknown = |id| HandedSession { id, read_to: 0, typed: true };
    Ok(found
        .iter()
        .map(|process| DetachedPty::found(Arc::clone(helper), unknown(process.id), process, sessions))
        .collect())
}

/// Takes over what the last app handed on, or ends what it left behind.
fn adopt(helper: &Arc<PtyHelper>, sessions: &WorkspaceSessions) -> Vec<DetachedPty> {
    let handed = loop {
        match helper.adopt() {
            Adoption::Adopted(handed) => break handed,
            Adoption::Nothing => return Vec::new(),
            Adoption::NotYet if helper.is_leaving() => return Vec::new(),
            Adoption::NotYet => pause(ADOPTION_PAUSE),
        }
    };
    let processes = loop {
        match helper.list(None) {
            Ok(processes) => break processes,
            Err(_) if helper.is_leaving() => return Vec::new(),
            Err(_) => pause(ADOPTION_PAUSE),
        }
    };
    let mut adopted = Vec::new();
    for session in handed {
        let Some(process) = processes.iter().find(|process| process.id == session.id) else { continue };
        adopted.push(DetachedPty::found(Arc::clone(helper), session, process, sessions));
    }
    // The last app may have lost track of one.
    adopted.extend(strays(helper, None, WORKSPACE_EXIT_TIMEOUT, sessions).unwrap_or_default());
    adopted
}
