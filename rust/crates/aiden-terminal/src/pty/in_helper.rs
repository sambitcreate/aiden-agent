//! A session whose shell runs in the PTY helper, so it outlives the app.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use aiden_core::Clock;

use super::ingest::Ingest;
use super::processes::{ShellRef, command_base_name};
use super::watch::ForegroundWatch;
use super::{Launch, LocalPty, PendingStart, PtySpec, lock, spawn_foreground_monitor};
use crate::helper::client::is_alive;
use crate::helper::protocol::{CreatePty, Lifecycle, ProcessInfo, encode_base64};
use crate::helper::{DetachedSession, HandedSession, HelperError, HelperSession, PtyHelper, Sink, Start, Typist};
use crate::history::HistoryLog;
use crate::sessions::{ShellExit, WorkspaceSessions};
use crate::vt::VtScreen;

/// How a session's start is going, as its thread tells its owner.
#[derive(Debug, Default)]
struct Progress {
    started: AtomicBool,
    /// The shell started, and nobody has been told.
    opened: AtomicBool,
    /// The helper cannot run it: start it without one.
    fall_back: AtomicBool,
    /// The owner is gone, so nobody will.
    closed: AtomicBool,
}

/// The helper's half of a [`LocalPty`].
pub(super) struct HostedShell {
    session: HelperSession,
    progress: Arc<Progress>,
    /// Starts the shell without the helper. Kept until the helper has started it.
    launch: Option<Launch>,
    /// Typed before the shell started, for the same case.
    unsent: Vec<u8>,
}

impl HostedShell {
    pub(super) fn take_opened(&self) -> bool {
        self.progress.opened.swap(false, Ordering::SeqCst)
    }

    pub(super) fn write(&mut self, bytes: &[u8]) {
        if self.progress.started.load(Ordering::SeqCst) {
            self.unsent = Vec::new();
        } else {
            self.unsent.extend_from_slice(bytes);
        }
        self.session.write(bytes);
    }

    pub(super) fn resize(&self, cols: u16, rows: u16) {
        self.session.resize(cols, rows);
    }
}

/// A running shell that no window shows.
#[derive(Debug)]
pub struct DetachedPty {
    pub workspace_id: String,
    shell: String,
    /// `None` while it is still starting.
    pid: Option<u32>,
    session: DetachedSession,
}

impl DetachedPty {
    /// A shell the helper runs that this app has not shown yet. A removal of its workspace checks
    /// on it from now on.
    pub(super) fn found(
        helper: Arc<PtyHelper>,
        session: HandedSession,
        process: &ProcessInfo,
        sessions: &WorkspaceSessions,
    ) -> Self {
        if process.lifecycle == Lifecycle::Running {
            sessions.track(&process.group_id, process.pid.unwrap_or(0));
        }
        Self {
            workspace_id: process.group_id.clone(),
            shell: process.command.first().cloned().unwrap_or_default(),
            pid: process.pid,
            session: DetachedSession::handed(helper, session),
        }
    }

    /// Whether the shell has not exited since its window went.
    pub(super) fn is_running(&self) -> bool {
        self.pid.is_none_or(is_alive)
    }

    /// Hangs the shell up. A removal of its workspace waits for it.
    pub fn close(self, sessions: &WorkspaceSessions) {
        let exit = Arc::<ShellExit>::default();
        sessions.exiting(&self.workspace_id, &exit);
        self.session.close(move || exit.settle());
    }

    /// Waits for its last output to be saved, then says how the next app finds it. `None` if it
    /// never started.
    pub fn settle(self) -> Option<HandedSession> {
        self.session.settle()
    }
}

impl LocalPty {
    /// Runs the shell in `helper`. Call it before the shell starts.
    pub fn use_helper(&mut self, helper: Arc<PtyHelper>) {
        self.helper = Some(helper);
    }

    /// A session for a shell already running in the helper, whose window went. It attaches at once,
    /// so a tab nobody has looked at yet knows its program; the shell keeps its size until then.
    pub fn resume(
        spec: PtySpec<'_>,
        detached: DetachedPty,
        sessions: WorkspaceSessions,
        clock: Arc<dyn Clock>,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let mut pty = Self::spawn_deferred(spec, clock, on_wake);
        pty.resolved_shell.clone_from(&detached.shell);
        pty.preferred_shell_skipped = false;
        pty.typed.store(detached.session.typed, Ordering::SeqCst);
        pty.sessions = Some(sessions);
        if let Some(PendingStart { launch, .. }) = pty.pending.take() {
            pty.resume_in_helper(detached, &launch);
        }
        pty
    }

    /// Stops showing the shell and leaves it running. `None` when it has ended or cannot run on
    /// its own, and then it ends with this session.
    pub fn detach(mut self) -> Option<DetachedPty> {
        let falls_back = |hosted: &HostedShell| hosted.progress.fall_back.load(Ordering::SeqCst);
        let (ended, pid) = {
            let guard = lock(&self.shared);
            (guard.exited && !guard.lost, guard.shell_pid)
        };
        if ended || self.hosted.as_ref().is_none_or(falls_back) {
            return None;
        }
        let hosted = self.hosted.take()?;
        Some(DetachedPty {
            pid,
            workspace_id: self.workspace_id.clone(),
            shell: self.resolved_shell.clone(),
            session: hosted.session.detach(self.has_typed()),
        })
    }

    /// Starts the shell in the helper, or gives `launch` back when there is none to use.
    pub(super) fn start_in_helper(&mut self, launch: Launch) -> Option<Launch> {
        let (Some(helper), Some(env)) = (self.helper.clone(), &launch.env) else { return Some(launch) };
        let mut env: BTreeMap<String, String> = env.iter().cloned().collect();
        env.insert("TERM".to_owned(), "xterm-256color".to_owned());
        match &launch.original_shell {
            Some(shell) => env.insert("SHELL".to_owned(), shell.clone()),
            None => env.remove("SHELL"),
        };
        let (cols, rows) = self.with_screen(|vt| (vt.cols(), vt.rows()));
        let request = CreatePty {
            program: self.resolved_shell.clone(),
            args: vec!["-i".to_owned()],
            cwd: launch.cwd.to_string_lossy().into_owned(),
            env,
            group_id: self.workspace_id.clone(),
            title: command_base_name(&self.resolved_shell),
            cols,
            rows,
            seed_base64: (!launch.history.is_empty()).then(|| encode_base64(launch.history.as_bytes())),
        };
        match self.host(helper, Start::Create(request), &launch) {
            Ok(mut hosted) => {
                hosted.launch = Some(launch);
                self.hosted = Some(hosted);
                None
            }
            Err(_) => Some(launch),
        }
    }

    fn resume_in_helper(&mut self, detached: DetachedPty, launch: &Launch) {
        let helper = detached.session.helper();
        match self.host(helper, Start::Resume(detached.session), launch) {
            Ok(hosted) => self.hosted = Some(hosted),
            Err(error) => self.fail_to_start(&format!("Failed to open terminal: {error}"), launch.clock.now_ms()),
        }
    }

    fn host(&mut self, helper: Arc<PtyHelper>, start: Start, launch: &Launch) -> std::io::Result<HostedShell> {
        self.renew_watch();
        let progress = Arc::<Progress>::default();
        let typist = Arc::<OnceLock<Typist>>::default();
        let log = Arc::new(Mutex::new(HistoryLog::open(launch.history_path.clone())));
        let sink = SessionSink {
            ingest: Ingest::new(
                Arc::clone(&self.shared),
                Arc::clone(&launch.clock),
                Arc::clone(&self.wake),
                log,
                Arc::clone(&self.watch),
            ),
            progress: Arc::clone(&progress),
            typist: Arc::clone(&typist),
            shell: self.resolved_shell.clone(),
            exit: Arc::clone(&self.exit),
            sessions: self.sessions.clone().map(|sessions| (sessions, self.workspace_id.clone())),
            watch: Some(Arc::clone(&self.watch)),
            is_new: matches!(start, Start::Create(_)),
        };
        let size = matches!(start, Start::Create(_)).then(|| self.with_screen(|vt| (vt.cols(), vt.rows())));
        let session = HelperSession::open(helper, start, size, Box::new(sink))?;
        drop(typist.set(session.typist()));
        Ok(HostedShell { session, progress, launch: None, unsent: Vec::new() })
    }

    /// Starts the shell without the helper if the helper could not.
    pub(super) fn fall_back_if_needed(&mut self) {
        let Some(hosted) = &mut self.hosted else { return };
        if hosted.progress.started.load(Ordering::SeqCst) {
            hosted.launch = None;
            return;
        }
        if !hosted.progress.fall_back.load(Ordering::SeqCst) {
            return;
        }
        let Some(HostedShell { launch: Some(launch), unsent, .. }) = self.hosted.take() else { return };
        self.start_under_script(launch);
        if !unsent.is_empty() {
            super::write_to(&self.stdin, &unsent);
        }
    }

    /// Hangs up the helper's shell when its window closes.
    pub(super) fn close_hosted(&mut self) {
        let Some(hosted) = self.hosted.take() else { return };
        let lost = {
            // With the lock, so a session that loses its shell now sees that nobody holds it.
            let guard = lock(&self.shared);
            if guard.exited && !guard.lost {
                return;
            }
            hosted.progress.closed.store(true, Ordering::SeqCst);
            guard.lost
        };
        if let Some(sessions) = &self.sessions {
            sessions.exiting(&self.workspace_id, &self.exit);
        }
        if lost {
            let exit = Arc::clone(&self.exit);
            hosted.session.detach(self.has_typed()).close(move || exit.settle());
            return;
        }
        hosted.session.close();
        if hosted.progress.fall_back.load(Ordering::SeqCst) {
            // Nothing runs, and the thread that would have said so has ended.
            self.exit.settle();
        }
    }
}

/// Shows what the helper sends. Runs on the session's thread.
struct SessionSink {
    ingest: Ingest,
    progress: Arc<Progress>,
    /// Set as soon as the session exists, long before a program is owed a reply.
    typist: Arc<OnceLock<Typist>>,
    shell: String,
    exit: Arc<ShellExit>,
    sessions: Option<(WorkspaceSessions, String)>,
    /// For the foreground monitor, which the first start takes it for.
    watch: Option<Arc<ForegroundWatch>>,
    /// A shell this session starts, not one that was running.
    is_new: bool,
}

impl Sink for SessionSink {
    fn started(&mut self, process: &ProcessInfo) {
        let Some(watch) = self.watch.take() else { return };
        let shared = &self.ingest.shared;
        if let Some(pid) = process.pid {
            lock(shared).shell_pid = Some(pid);
            let (wake, sessions) = (Arc::clone(&self.ingest.wake), self.sessions.clone());
            let shell = self.shell.clone();
            spawn_foreground_monitor(ShellRef::Known(pid), shell, Arc::clone(shared), watch, wake, sessions);
        }
        self.progress.started.store(true, Ordering::SeqCst);
        self.progress.opened.store(self.is_new, Ordering::SeqCst);
        self.ingest.wake.wake_now();
    }

    fn restore(&mut self, checkpoint: &[u8], cols: u16, rows: u16) {
        let mut screen = VtScreen::new(cols, rows);
        screen.write_bytes(checkpoint, self.ingest.clock.now_ms());
        // The program's old questions were answered when it asked them.
        drop(screen.take_responses());
        let mut guard = lock(&self.ingest.shared);
        if guard.laid_out {
            // The window keeps its size, and the shell is sized to it next.
            screen.resize(guard.screen.cols(), guard.screen.rows());
        }
        guard.screen = screen;
        guard.revision += 1;
        drop(guard);
        self.ingest.wake.wake_now();
    }

    fn missed(&mut self, bytes: &[u8]) {
        self.ingest.catch_up(bytes);
    }

    fn output(&mut self, bytes: &[u8], answer: bool) {
        if bytes.is_empty() {
            return;
        }
        self.ingest.save(bytes);
        let replies = self.ingest.show(bytes);
        if answer
            && !replies.is_empty()
            && let Some(typist) = self.typist.get()
        {
            typist.write(&replies);
        }
        self.ingest.wake();
    }

    fn exited(&mut self) {
        self.ingest.end();
        self.exit.settle();
    }

    fn failed(&mut self, error: &HelperError) {
        let started = self.progress.started.load(Ordering::SeqCst);
        if self.is_new && !started && error.allows_fallback() {
            // Such a shell ends with this app, also at an update.
            eprintln!("aiden: a terminal runs without the helper that would keep it: {error}");
            self.progress.fall_back.store(true, Ordering::SeqCst);
            if !self.progress.closed.load(Ordering::SeqCst) {
                self.ingest.wake.wake_now();
                return;
            }
        }
        drop(self.ingest.show(format!("\r\n{error}\r\n").as_bytes()));
        lock(&self.ingest.shared).failure = Some(error.to_string());
        self.exited();
    }

    fn lost(&mut self, error: &HelperError) -> bool {
        let mut guard = lock(&self.ingest.shared);
        if self.progress.closed.load(Ordering::SeqCst) {
            return false;
        }
        guard.lost = true;
        guard.failure =
            Some(format!("{error} The terminal is still running. Open the terminal panel to return to it."));
        drop(guard);
        self.ingest.end();
        true
    }
}
