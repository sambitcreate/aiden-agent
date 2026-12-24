//! port-of: main/services/terminal.test.ts
//!
//! The service cases about shells that outlive their pane: another workspace on screen, an
//! update's restart, a quit, and a build whose helper does not run. Real shells in the real
//! helper, as `aiden-desktop` runs them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock, Platform, SystemClock};
use aiden_terminal::helper::{Config, Trust};
use aiden_terminal::pty::{DetachedPty, Hosting};
use aiden_terminal::sessions::{WORKSPACE_EXIT_TIMEOUT, WorkspaceSessions};
use aiden_terminal::{LocalPty, PtySpec, TerminalPhase};

const HELPER: &str = env!("CARGO_BIN_EXE_aiden-pty");

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(20);
    while !done() {
        assert!(clock.monotonic() < deadline, "timed out waiting for {what}");
        std::thread::park_timeout(Duration::from_millis(10));
    }
}

/// Whether the shell still runs, or on Linux anything in the session it led.
fn session_has_members(shell: u32) -> bool {
    let column = if cfg!(target_os = "macos") { "pgid=" } else { "sid=" };
    let output = Command::new("/bin/ps").args(["-A", "-o", column, "-o", "stat="]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        let mut columns = line.split_whitespace();
        columns.next() == Some(shell.to_string().as_str()) && columns.next().is_some_and(|stat| !stat.starts_with('Z'))
    })
}

/// The part of the desktop app that owns terminals.
struct App {
    user_data: PathBuf,
    sessions: WorkspaceSessions,
    hosting: Hosting,
}

impl App {
    fn launch(user_data: &Path) -> Self {
        Self::launch_with(user_data, Path::new(HELPER))
    }

    fn launch_with(user_data: &Path, helper: &Path) -> Self {
        let sessions = WorkspaceSessions::new(Arc::new(|shell| Ok(session_has_members(shell))));
        let mut hosting = Hosting::default();
        let config = Config::new(user_data, helper.to_owned(), Trust::Development);
        hosting.start(config, Arc::new(SystemClock::new()), sessions.clone(), || {});
        Self { user_data: user_data.to_owned(), sessions, hosting }
    }

    fn history(&self) -> PathBuf {
        self.user_data.join("history.log")
    }

    fn pane(
        &self,
        cwd: &Path,
        open: impl FnOnce(PtySpec<'_>, Arc<dyn Clock>, Arc<dyn Fn() + Send + Sync>) -> LocalPty,
    ) -> LocalPty {
        let startup = self.user_data.join("startup.sh");
        fs::write(&startup, "PS1='ready> '\n").unwrap();
        let env = [
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("SHELL".to_owned(), "/bin/sh".to_owned()),
            ("ENV".to_owned(), startup.to_string_lossy().into_owned()),
        ];
        let spec = PtySpec {
            id: 1,
            workspace_id: "ws".to_owned(),
            cwd,
            platform: Platform::current(),
            shell_env: Some("/bin/sh"),
            env: Some(&env),
            cols: 80,
            rows: 24,
            history_path: self.history(),
        };
        let mut pane = open(spec, Arc::new(SystemClock::new()), Arc::new(|| {}));
        pane.track_in(self.sessions.clone());
        pane.use_helper(Arc::clone(self.hosting.helper().unwrap()));
        pane.ensure_started();
        pane
    }

    fn open(&self) -> LocalPty {
        let mut pane = self.pane(&self.user_data, LocalPty::spawn_deferred);
        eventually("the shell to start", || pane.take_opened());
        wait_for(&pane, "ready>");
        pane
    }

    fn resume(&self, shell: DetachedPty) -> LocalPty {
        self.pane(&self.user_data, |spec, clock, on_wake| LocalPty::resume_deferred(spec, shell, clock, on_wake))
    }

    fn resume_only(&mut self) -> LocalPty {
        let mut shells = self.hosting.take("ws");
        assert_eq!(shells.len(), 1, "{shells:?}");
        self.resume(shells.remove(0))
    }

    /// Quits, and waits for all of it.
    fn quit(mut self, panes: Vec<LocalPty>, restarting: bool) {
        self.hosting.shut_down(panes, restarting).expect("the helper has to be told")();
    }
}

fn wait_for(pane: &LocalPty, text: &str) {
    eventually(&format!("{text:?} on screen"), || {
        assert_ne!(pane.phase(), TerminalPhase::Exited, "{}", pane.with_screen(|vt| vt.visible_text()));
        pane.with_screen(|vt| vt.visible_text().contains(text))
    });
}

/// ts: renderer reload or crash detaches daemon PTY without killing it, and reattaches with VT checkpoint
#[test]
fn a_shell_keeps_running_while_another_workspace_is_on_screen() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let mut pane = app.open();
    pane.write_input(b"name=kept; echo $((40 + 2))-before\r");
    wait_for(&pane, "42-before");
    let shell = pane.shell_pid();
    app.hosting.detach([pane]);
    assert_eq!(app.hosting.workspaces().collect::<Vec<_>>(), ["ws"]);
    assert!(app.hosting.take("another").is_empty());

    let mut pane = app.resume_only();
    wait_for(&pane, "42-before");
    assert_eq!(pane.shell_pid(), shell, "the same shell");
    assert!(pane.has_typed(), "closing it still asks first");
    assert!(!pane.take_opened(), "it is not a newly opened terminal");
    pane.resize(100, 30);
    pane.write_input(b"echo $name-$(stty size)\r");
    wait_for(&pane, "kept-30 100");
    app.quit(vec![pane], false);
}

/// ts: reattach merges persisted scrollback ahead of checkpoint without duplicating overlap or wiping scrollback
#[test]
fn terminals_come_back_after_an_update_restarts_the_app() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let mut pane = app.open();
    let go = temp.path().join("go");
    pane.write_input(b"while [ ! -e go ]; do sleep 0.05; done; echo $((50 + 1))-between\r");
    eventually("the job", || pane.foreground_command().as_deref() == Some("sleep"));
    let shell = pane.shell_pid().unwrap();
    app.quit(vec![pane], true);

    // Written while no app runs.
    fs::write(&go, "").unwrap();
    let mut app = App::launch(temp.path());
    eventually("the shells back", || app.hosting.take_adopted());
    let mut pane = app.resume_only();
    wait_for(&pane, "51-between");
    assert_eq!(pane.shell_pid(), Some(shell));
    pane.write_input(b"echo $((60 + 1))-after\r");
    wait_for(&pane, "61-after");
    let history = fs::read_to_string(app.history()).unwrap();
    assert_eq!(history.matches("51-between").count(), 1, "saved once, by whichever app came to it:\n{history}");
    assert_eq!(history.matches("61-after").count(), 1);

    drop(pane);
    assert_eq!(app.sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}

/// rust-only: shells nobody looked at between two updates are handed on again.
#[test]
fn a_shell_survives_two_restarts_without_being_shown() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid();
    app.quit(vec![pane], true);
    App::launch(temp.path()).quit(Vec::new(), true);

    let mut app = App::launch(temp.path());
    eventually("the shells back", || app.hosting.take_adopted());
    let pane = app.resume_only();
    wait_for(&pane, "ready>");
    assert_eq!(pane.shell_pid(), shell);
    app.quit(vec![pane], false);
}

/// rust-only: a plain quit ends every terminal, on screen or not.
#[test]
fn a_quit_ends_the_shells_it_does_not_hand_over() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let (shown, hidden) = (app.open(), app.open());
    let shells = [shown.shell_pid().unwrap(), hidden.shell_pid().unwrap()];
    app.hosting.detach([hidden]);
    app.quit(vec![shown], false);
    eventually("the shells to end", || !shells.into_iter().any(session_has_members));
    let mut next = App::launch(temp.path());
    assert!(!next.hosting.take_adopted());
    assert!(next.hosting.take("ws").is_empty());
}

/// ts: closeForWorkspaceAndWait terminates detached daemon PTYs, while prepareRestartHandoff preserves them and shutdown stops daemon
#[test]
fn a_removed_workspace_ends_its_hidden_shells() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    app.hosting.close("another", &app.sessions);
    assert!(session_has_members(shell));
    app.hosting.close("ws", &app.sessions);
    assert_eq!(app.sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}

/// rust-only: a restored pane that is closed before it is laid out still ends its shell.
#[test]
fn a_shell_whose_pane_closes_before_it_is_shown_ends() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    let shells = app.hosting.take("ws");
    let spec = PtySpec {
        id: 1,
        workspace_id: "ws".to_owned(),
        cwd: temp.path(),
        platform: Platform::current(),
        shell_env: Some("/bin/sh"),
        env: Some(&[]),
        cols: 80,
        rows: 24,
        history_path: app.history(),
    };
    for detached in shells {
        let mut pane = LocalPty::resume_deferred(spec.clone(), detached, Arc::new(SystemClock::new()), Arc::new(|| {}));
        pane.track_in(app.sessions.clone());
        drop(pane);
    }
    assert_eq!(app.sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}

/// ts: daemon startup or protocol failure falls back cleanly to in-process node-pty with diagnostics
#[test]
fn a_terminal_works_without_a_helper() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch_with(temp.path(), &temp.path().join("no-such-helper"));
    let mut pane = app.pane(temp.path(), LocalPty::spawn_deferred);
    pane.write_input(b"echo $((70 + 1))-typed-early\r");
    eventually("the shell to start", || pane.take_opened());
    wait_for(&pane, "71-typed-early");
    assert!(!pane.take_opened(), "it opened once");
}

/// ts: detach closes node-pty fallback sessions and detaches daemon sessions without exhausting the 8-session cap across workspaces
#[test]
fn a_shell_started_without_the_helper_ends_with_its_pane() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch_with(temp.path(), &temp.path().join("no-such-helper"));
    let pane = app.open();
    eventually("the shell's pid", || pane.shell_pid().is_some());
    let shell = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    assert!(app.hosting.take("ws").is_empty(), "it cannot run without its pane");
    assert_eq!(app.sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    assert!(!session_has_members(shell));
}

/// rust-only: a shell that cannot start says so and is not counted as opened.
#[test]
fn a_shell_that_cannot_start_says_why() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let mut pane = app.pane(&temp.path().join("gone"), LocalPty::spawn_deferred);
    eventually("the refusal", || pane.phase() == TerminalPhase::Exited);
    assert!(!pane.take_opened());
    assert!(pane.with_screen(|vt| !vt.visible_text().trim().is_empty()));
    app.quit(vec![pane], false);
}

/// ts: daemon helpers behave cleanly without a daemon and when reattaching or closing a workspace
#[test]
fn an_app_without_a_helper_has_nothing_to_hand_over() {
    let mut hosting = Hosting::default();
    let sessions = WorkspaceSessions::new(Arc::new(|_| Ok(false)));
    assert!(!hosting.take_adopted());
    assert!(hosting.take("ws").is_empty());
    hosting.close("ws", &sessions);
    assert_eq!(sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    assert!(hosting.shut_down(Vec::new(), true).is_none());
}

/// ts: createDaemonSession forwards non-empty pre-subscribe replay before live output
#[test]
fn what_a_shell_prints_as_it_starts_is_shown_and_saved_once() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let pane = app.open();
    let shown = pane.with_screen(|vt| vt.visible_text());
    assert_eq!(shown.matches("ready>").count(), 1, "{shown}");
    let history = fs::read_to_string(app.history()).unwrap();
    assert_eq!(history.matches("ready>").count(), 1, "{history}");
    app.quit(vec![pane], false);
}

/// ts: daemon-backed terminal creates, streams output, handles foreground events, resizes, and closes cleanly
#[test]
fn a_hosted_terminal_runs_sizes_and_closes_like_any_other() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let mut pane = app.open();
    assert_eq!(pane.check_foreground_command_now(), None, "nothing to lose yet");
    pane.resize(90, 20);
    pane.write_input(b"echo $(stty size) $SHELL $TERM\r");
    wait_for(&pane, "20 90 /bin/sh xterm-256color");
    pane.write_input(b"sleep 60\r");
    eventually("the job on the tab", || pane.foreground_command().as_deref() == Some("sleep"));
    assert_eq!(pane.check_foreground_command_now().as_deref(), Some("sleep"));
    let shell = pane.shell_pid().unwrap();
    drop(pane);
    assert_eq!(app.sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}
