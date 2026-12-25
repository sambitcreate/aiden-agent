//! rust-only: main #1159 (main/services/terminal.test.ts), which this branch does not have yet.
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
use aiden_terminal::sessions::{AUDIT_FAILED, MAX_TERMINAL_SESSIONS, WORKSPACE_EXIT_TIMEOUT, WorkspaceSessions};
use aiden_terminal::{LocalPty, PtySpec, TerminalPhase};

use crate::Must;

mod trouble;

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
    let output = Command::new("/bin/ps").args(["-A", "-o", column, "-o", "stat="]).output().must();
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
        hosting.start(config, Arc::new(SystemClock::new()), &sessions, Arc::new(|| {}));
        Self { user_data: user_data.to_owned(), sessions, hosting }
    }

    /// `closeForWorkspaceAndWait(id)`, as a worktree's removal asks for it.
    fn remove_workspace(&mut self, workspace_id: &str) -> Result<(), String> {
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + WORKSPACE_EXIT_TIMEOUT;
        loop {
            if let Some(wait) = self.hosting.close_to_wait(workspace_id, &self.sessions) {
                return wait();
            }
            if clock.monotonic() >= deadline {
                return Err(AUDIT_FAILED.to_owned());
            }
            std::thread::park_timeout(Duration::from_millis(10));
            self.hosting.take_arrived(&self.sessions);
        }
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
        fs::write(&startup, "PS1='ready> '\n").must();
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
        pane.use_helper(Arc::clone(self.hosting.helper().must()));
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
        let sessions = self.sessions.clone();
        let mut pane =
            self.pane(&self.user_data, |spec, clock, on_wake| LocalPty::resume(spec, shell, sessions, clock, on_wake));
        pane.resize(80, 24);
        // Until the helper answers, the screen shows the saved history.
        eventually("the helper's screen", || pane.shell_pid().is_some());
        pane
    }

    fn arrived(&mut self) -> bool {
        self.hosting.take_arrived(&self.sessions)
    }

    fn take(&mut self, workspace: &str) -> Vec<DetachedPty> {
        self.hosting.take(workspace, MAX_TERMINAL_SESSIONS, &self.sessions)
    }

    fn resume_only(&mut self) -> LocalPty {
        let mut shells = self.take("ws");
        assert_eq!(shells.len(), 1, "{shells:?}");
        self.resume(shells.remove(0))
    }

    /// Quits, and waits for all of it.
    fn quit(mut self, panes: Vec<LocalPty>, restarting: bool) {
        self.hosting.shut_down(panes, restarting, &self.sessions)();
    }
}

fn wait_for(pane: &LocalPty, text: &str) {
    eventually(&format!("{text:?} on screen"), || {
        assert_ne!(pane.phase(), TerminalPhase::Exited, "{}", pane.with_screen(|vt| vt.visible_text()));
        pane.with_screen(|vt| vt.visible_text().contains(text))
    });
}

/// rust-only: main #1159 "renderer reload or crash detaches daemon PTY without killing it, and reattaches with VT checkpoint"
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
    assert!(app.take("another").is_empty());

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

/// rust-only: main's `attach` gives `snapshot` the saved history and the helper's screen
/// (terminal.ts:1077), so a chat that reads a terminal gets what it printed out of sight too.
#[test]
fn what_a_hidden_shell_printed_can_be_read_as_text() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let mut pane = app.open();
    let [started, go, done] = ["started", "go", "done"].map(|name| temp.path().join(name));
    pane.write_input(
        b"touch started; while [ ! -e go ]; do sleep 0.1; done; echo $((50 + 1))-hidden; sleep 1; touch done\r",
    );
    eventually("the job", || started.exists());
    app.hosting.detach([pane]);
    fs::write(&go, "").unwrap();
    eventually("the job to end", || done.exists());
    let pane = app.resume_only();
    eventually("the text", || pane.output_snapshot(8_192).text.contains("51-hidden"));
    app.quit(vec![pane], false);
}

/// rust-only: main #1159 "reattach merges persisted scrollback ahead of checkpoint without duplicating overlap or wiping scrollback"
#[test]
fn terminals_come_back_after_an_update_restarts_the_app() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let mut pane = app.open();
    let go = temp.path().join("go");
    pane.write_input(b"while [ ! -e go ]; do sleep 1; done; echo $((50 + 1))-between\r");
    eventually("the job", || pane.foreground_command().as_deref() == Some("sleep"));
    let shell = pane.shell_pid().unwrap();
    app.quit(vec![pane], true);

    // Written while no app runs.
    fs::write(&go, "").unwrap();
    let mut app = App::launch(temp.path());
    eventually("the shells back", || app.arrived());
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
    eventually("the shells back", || app.arrived());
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
    assert!(!next.arrived());
    assert!(next.take("ws").is_empty());
}

/// rust-only: main #1159 "closeForWorkspaceAndWait terminates detached daemon PTYs, while prepareRestartHandoff preserves them and shutdown stops daemon"
#[test]
fn a_removed_workspace_ends_its_hidden_shells() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    app.hosting.close("another", &app.sessions);
    assert!(session_has_members(shell));
    assert_eq!(app.remove_workspace("ws"), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}

/// rust-only: as `listForWorkspace` lists running shells only.
#[test]
fn a_shell_that_ended_out_of_sight_does_not_come_back() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let mut pane = app.open();
    let shell = pane.shell_pid().unwrap();
    pane.write_input(b"while [ ! -e go ]; do sleep 0.05; done; exit\r");
    wait_for(&pane, "-e go");
    app.hosting.detach([pane]);
    assert_eq!(app.hosting.workspaces().count(), 1);
    fs::write(temp.path().join("go"), "").unwrap();
    eventually("the shell to end", || !session_has_members(shell));
    eventually("nothing to show", || app.hosting.workspaces().count() == 0);
    assert!(app.take("ws").is_empty());
    app.quit(Vec::new(), false);
}

/// rust-only: shells past what a window may show wait for the next look.
#[test]
fn shells_past_the_window_limit_stay_running_out_of_sight() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let (first, second) = (app.open(), app.open());
    app.hosting.detach([first, second]);
    let shown = app.hosting.take("ws", 1, &app.sessions);
    assert_eq!(shown.len(), 1);
    assert_eq!(app.hosting.workspaces().count(), 1);
    assert_eq!(app.take("ws").len(), 1);
    app.quit(Vec::new(), false);
}

/// rust-only: a pane closed while its shell is still being restored ends the shell.
#[test]
fn a_shell_whose_pane_closes_as_it_comes_back_ends() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    let shells = app.take("ws");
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
        let (sessions, clock) = (app.sessions.clone(), Arc::new(SystemClock::new()));
        drop(LocalPty::resume(spec.clone(), detached, sessions, clock, Arc::new(|| {})));
    }
    assert_eq!(app.sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}

/// rust-only: main #1159 "daemon session IDs include daemon instance_id so a restarted daemon never collides with stale IDs"
#[test]
fn a_shell_lost_with_its_helper_never_comes_back_as_the_next_helper_s() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let pane = app.open();
    let lost = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    let registration = fs::read_dir(temp.path().join("pty-helper")).unwrap().find_map(|entry| {
        let text = fs::read_to_string(entry.unwrap().path().join("service.json")).ok()?;
        serde_json::from_str::<serde_json::Value>(&text).ok()
    });
    let helper = registration.unwrap()["pid"].as_u64().unwrap().to_string();
    assert!(Command::new("/bin/kill").args(["-KILL", &helper]).status().unwrap().success());
    eventually("the shell to end with it", || !session_has_members(lost));

    // The new helper's first shell, as the lost one was the old helper's.
    let pane = app.open();
    let shell = pane.shell_pid();
    assert_ne!(shell, Some(lost));
    assert!(app.take("ws").is_empty(), "nothing of the old helper's comes back");
    app.hosting.detach([pane]);
    let pane = app.resume_only();
    assert_eq!(pane.shell_pid(), shell);
    app.quit(vec![pane], false);
}

/// rust-only: main attaches every shell that comes back, not only the one in front
/// (workspace-terminal-provider.tsx:118), and sizes each when it is shown.
#[test]
fn a_shell_in_a_tab_nobody_has_opened_yet_is_live_at_its_own_size() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let mut pane = app.open();
    pane.resize(100, 30);
    pane.write_input(b"echo first-$(stty size)\r");
    wait_for(&pane, "first-30 100");
    app.hosting.detach([pane]);
    let shell = app.take("ws").remove(0);
    let sessions = app.sessions.clone();
    let mut pane =
        app.pane(&app.user_data, |spec, clock, on_wake| LocalPty::resume(spec, shell, sessions, clock, on_wake));
    eventually("the helper's screen", || pane.shell_pid().is_some());
    pane.write_input(b"echo hidden-$(stty size); sleep 60\r");
    wait_for(&pane, "hidden-30 100");
    eventually("its program", || pane.foreground_command().as_deref() == Some("sleep"));
    pane.write_input(b"\x03");
    eventually("the prompt", || pane.foreground_command().is_none());
    // The size it is shown at is the one it was opened with, so nothing seems to change.
    pane.resize(80, 24);
    pane.write_input(b"echo shown-$(stty size)\r");
    wait_for(&pane, "shown-24 80");
    app.quit(vec![pane], false);
}

/// rust-only: main #1159 "daemon startup or protocol failure falls back cleanly to in-process node-pty with diagnostics"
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

/// rust-only: main #1159 "detach closes node-pty fallback sessions and detaches daemon sessions without exhausting the 8-session cap across workspaces"
#[test]
fn a_shell_started_without_the_helper_ends_with_its_pane() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch_with(temp.path(), &temp.path().join("no-such-helper"));
    let pane = app.open();
    eventually("the shell's pid", || pane.shell_pid().is_some());
    let shell = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    assert!(app.take("ws").is_empty(), "it cannot run without its pane");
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
    let why = pane.failure().unwrap();
    assert!(why.starts_with("Could not start the shell"), "{why}");
    assert!(pane.with_screen(|vt| vt.visible_text().contains("Could not start the shell")));
    app.quit(vec![pane], false);
}

/// rust-only: main #1159 "daemon helpers behave cleanly without a daemon and when reattaching or closing a workspace"
#[test]
fn an_app_without_a_helper_has_nothing_to_hand_over() {
    let mut hosting = Hosting::default();
    let sessions = WorkspaceSessions::new(Arc::new(|_| Ok(false)));
    assert!(!hosting.take_arrived(&sessions));
    assert!(hosting.take("ws", MAX_TERMINAL_SESSIONS, &sessions).is_empty());
    hosting.close("ws", &sessions);
    assert_eq!(sessions.wait_for_workspace("ws", WORKSPACE_EXIT_TIMEOUT), Ok(()));
    hosting.shut_down(Vec::new(), true, &sessions)();
}

/// rust-only: main #1159 "createDaemonSession forwards non-empty pre-subscribe replay before live output"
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

/// rust-only: main #1159 "daemon-backed terminal creates, streams output, handles foreground events, resizes, and closes cleanly"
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
