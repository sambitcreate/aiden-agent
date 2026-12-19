//! port-of: main/services/terminal.test.ts
//!
//! The service cases that need the window: which workspace a shell belongs to, the session cap,
//! and the opened-terminal count. The rest are in `aiden-terminal`.

use aiden_desktop::terminal::{TERMINAL_INPUT_KEY, TERMINAL_NEW_TAB_KEY, TERMINAL_TOGGLE_KEY};
use aiden_e2e::{AppHarness, Options};

fn open_terminal(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options.with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("a shell", |a| shell_pid(a, 0).is_some());
    app
}

fn shell_pid(app: &AppHarness, index: usize) -> Option<u32> {
    app.state().terminal.panes.get(index).and_then(|pane| pane.shell_pid())
}

fn opened_lines(app: &AppHarness) -> usize {
    std::fs::read_to_string(app.paths().user_data.join("logs").join("aiden-dev.log"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("[analytics debug]") && line.contains("terminal_opened"))
        .count()
}

/// ts: terminal inherits the macOS user CLI directories from a GUI launch
#[test]
fn terminal_inherits_the_macos_user_cli_directories_from_a_gui_launch() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let gui = aiden_core::EnvSnapshot::from_pairs([
        ("HOME", "/Users/person"),
        ("PATH", "/usr/bin:/bin"),
        ("SHELL", "/bin/sh"),
    ]);
    // What the app gives every terminal it starts (`AppEnv::child_env`).
    let child = aiden_tools::bounded_shell::agent_run_command_env(&gui);
    let path = child.iter().find(|(key, _)| key == "PATH").map(|(_, value)| value.clone()).expect("PATH");
    let dirs: Vec<&str> = path.split(':').collect();
    assert!(dirs.contains(&"/Users/person/.local/bin"), "{path}");
    assert!(dirs.contains(&"/opt/homebrew/bin"), "{path}");
}

/// ts: terminal teardown is scoped by workspace and renderer web contents
#[test]
fn terminal_teardown_is_scoped_by_workspace() {
    let mut app = open_terminal(Options::default());
    let workspace = app.state().terminal.panes[0].workspace_id.clone();
    let shell = shell_pid(&app, 0).expect("shell");
    app.with_app(|s| s.terminal.close_workspace_and_wait("another-workspace")).expect("nothing ran there");
    assert_eq!(shell_pid(&app, 0), Some(shell), "another workspace's teardown leaves this shell");
    let closed = app.with_app(|s| s.terminal.close_workspace_and_wait(&workspace));
    assert_eq!(closed, Ok(()));
    assert!(app.state().terminal.panes.is_empty());
    let members = aiden_worktrees::managed_worktree_session_has_members(i64::from(shell)).expect("audit");
    assert!(!members, "the shell's session is gone");
}

/// ts: terminal enforces the per-document session cap and history initialization order
#[test]
fn terminal_enforces_the_per_window_session_cap() {
    let mut app = open_terminal(Options::default());
    for count in 2..=8 {
        app.click_key(TERMINAL_NEW_TAB_KEY);
        assert_eq!(app.state().terminal.panes.len(), count);
    }
    app.click_key(TERMINAL_NEW_TAB_KEY);
    assert_eq!(app.state().terminal.panes.len(), 8);
    app.wait_until("the refusal", |a| a.has_text("A maximum of 8 terminal sessions can be open at once."));
}

/// ts: an opened terminal counts once, and one that could not start counts nothing
#[test]
fn an_opened_terminal_counts_once_and_one_that_could_not_start_counts_nothing() {
    // The reporter is one per process; no other harness may launch (and replace it) meanwhile.
    let _seams = aiden_e2e::hold_process_seams();
    let analytics = Options::default()
        .with_env("AIDEN_ANALYTICS_DEBUG", "1")
        .with_env("AIDEN_ANALYTICS", "1")
        .with_env("DO_NOT_TRACK", "0");
    let mut app = open_terminal(analytics);
    app.wait_until("the count", |a| opened_lines(a) == 1);
    app.h.focus(TERMINAL_INPUT_KEY);
    app.type_text("true");
    app.press("Enter");
    app.try_wait_until(300, &|_| false);
    assert_eq!(opened_lines(&app), 1, "a running shell is counted once");

    // The workspace folder is gone, so the next shell cannot start.
    let folder = app.workspace_dir().to_path_buf();
    std::fs::rename(&folder, folder.with_extension("moved")).expect("move the folder");
    app.click_key(TERMINAL_NEW_TAB_KEY);
    app.wait_until("the failed start", |a| {
        a.state().terminal.panes.get(1).is_some_and(|pane| pane.phase() == aiden_terminal::TerminalPhase::Exited)
    });
    assert_eq!(opened_lines(&app), 1);
}
