//! rust-only: main #1159 (renderer/components/workspace-terminal-provider.test.tsx), which this branch does not have yet.
//!
//! Terminals whose shells run in `aiden-pty`, through the app: they stay when the window shows
//! another workspace or restarts for an update, and end with a plain quit.

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::terminal::{
    TERMINAL_INPUT_KEY, TERMINAL_NEW_TAB_KEY, TERMINAL_TOGGLE_KEY, end_handed_over, start_hosting,
};
use aiden_desktop::workspaces::set_active_draft_workspace;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};

use super::terminal_output_text;

/// The app's executable, which its helper is built beside.
fn app_executable() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "debug" || name == "release"))
        .expect("cargo profile dir");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let status = Command::new("cargo")
        .args(["build", "--locked", "--offline", "--manifest-path"])
        .arg(&manifest)
        .args(["-p", "aiden-terminal", "--bin", "aiden-pty"])
        .env("CARGO_TARGET_DIR", profile_dir.parent().expect("target dir"))
        .status()
        .expect("build aiden-pty");
    assert!(status.success(), "cargo build aiden-pty failed");
    profile_dir.join("aiden-desktop")
}

fn launched(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

/// As `main.rs` does with every launch.
pub(crate) fn host_terminals(app: &mut AppHarness) {
    let exe = app_executable();
    app.with_app(|s| start_hosting(s, &exe));
    app.pump();
}

pub(crate) fn show_workspace(app: &mut AppHarness, id: &str) {
    let id = id.to_owned();
    app.h.update(move |s, _| {
        set_active_draft_workspace(s, &id);
        s.sync();
    });
    app.pump();
}

pub(crate) fn shells(app: &AppHarness) -> Vec<u32> {
    app.state().terminal.panes.iter().filter_map(|pane| pane.shell_pid()).collect()
}

/// Opens the drawer and waits for its first shell.
pub(crate) fn open_terminal(app: &mut AppHarness) -> u32 {
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("a shell", |a| shells(a).len() == 1);
    shells(app)[0]
}

pub(crate) fn run(app: &mut AppHarness, command: &str, shows: &str) {
    app.h.focus(TERMINAL_INPUT_KEY);
    app.type_text(command);
    app.press("Enter");
    app.wait_until(shows, |a| terminal_output_text(a).contains(shows));
}

pub(crate) fn is_running(shell: u32) -> bool {
    aiden_worktrees::managed_worktree_session_has_members(i64::from(shell)).expect("audit")
}

/// rust-only: main #1159 "switching workspaces detaches active sessions so fallback PTYs close and daemon PTYs release cap slots"
#[test]
fn terminals_keep_running_behind_another_workspace_and_come_back() {
    let other = format!("{E2E_WORKSPACE_ID}-2");
    let mut app = launched(Options::default().with_workspace("Website").with_workspace("Docs"));
    host_terminals(&mut app);
    let first = open_terminal(&mut app);
    run(&mut app, "kept=yes; echo $((40+2))-before", "42-before");
    app.click_key(TERMINAL_NEW_TAB_KEY);
    app.wait_until("a second shell", |a| shells(a).len() == 2);
    let both = shells(&app);

    show_workspace(&mut app, &other);
    app.wait_until("the drawer to close", |a| !a.state().terminal.is_visible());
    assert!(app.state().terminal.panes.is_empty(), "the other workspace has no terminals");
    let docs = open_terminal(&mut app);
    assert!(!both.contains(&docs));
    assert!(both.iter().all(|shell| is_running(*shell)));

    show_workspace(&mut app, E2E_WORKSPACE_ID);
    app.wait_until("both terminals back", |a| shells(a) == both);
    assert!(app.state().terminal.is_open(), "they are shown at once");
    assert_eq!(app.state().terminal.active_pane_id, Some(app.state().terminal.panes[0].id));
    app.wait_until("its screen", |a| terminal_output_text(a).contains("42-before"));
    run(&mut app, "echo kept-$kept", "kept-yes");
    assert_eq!(shells(&app)[0], first);

    // Leaving again before they are all attached loses none of them.
    for _ in 0..3 {
        show_workspace(&mut app, &other);
        show_workspace(&mut app, E2E_WORKSPACE_ID);
    }
    app.wait_until("both terminals back again", |a| shells(a) == both);
    run(&mut app, "echo still-$kept", "still-yes");

    // Removing a workspace ends the shells it left running out of sight.
    assert!(is_running(docs));
    assert_eq!(app.with_app(|s| s.terminal.close_workspace_and_wait(&other)), Ok(()));
    assert!(!is_running(docs));

    // And a plain quit ends every one, shown or not.
    show_workspace(&mut app, &other);
    app.wait_until("the drawer to close again", |a| a.state().terminal.panes.is_empty());
    let mut app = app.relaunch();
    assert!(!both.iter().any(|shell| is_running(*shell)));
    host_terminals(&mut app);
    app.try_wait_until(300, &|_| false);
    assert!(app.state().terminal.panes.is_empty(), "nothing was handed over");
}

/// The other half of that case: without the helper there is nothing to come back to.
#[test]
fn a_shell_without_a_helper_ends_when_its_workspace_leaves_the_window() {
    let mut app = launched(Options::default().with_workspace("Website").with_workspace("Docs"));
    let shell = open_terminal(&mut app);
    show_workspace(&mut app, &format!("{E2E_WORKSPACE_ID}-2"));
    app.wait_until("the drawer to close", |a| !a.state().terminal.is_visible());
    app.wait_until("the shell to end", |_| !is_running(shell));
    show_workspace(&mut app, E2E_WORKSPACE_ID);
    assert!(app.state().terminal.panes.is_empty());
}

/// The quiet half of "reattach surfaces real attach errors": a shell that is gone is no error.
#[test]
fn a_shell_that_ended_out_of_sight_is_skipped_without_a_word() {
    let other = format!("{E2E_WORKSPACE_ID}-2");
    let mut app = launched(Options::default().with_workspace("Website").with_workspace("Docs"));
    host_terminals(&mut app);
    open_terminal(&mut app);
    app.click_key(TERMINAL_NEW_TAB_KEY);
    app.wait_until("another shell", |a| shells(a).len() == 2);
    let all = shells(&app);
    show_workspace(&mut app, &other);
    app.wait_until("the drawer to close", |a| a.state().terminal.panes.is_empty());

    let ended = all[0];
    let status = Command::new("/bin/kill").args(["-KILL", &ended.to_string()]).status().expect("kill");
    assert!(status.success());
    app.wait_until("the shell to end", |_| !is_running(ended));
    let before = app.state().toasts.ids();
    show_workspace(&mut app, E2E_WORKSPACE_ID);
    app.wait_until("the other back", |a| shells(a) == all[1..]);
    assert_eq!(app.state().toasts.ids(), before, "and nobody is told");
}

/// Ends shells handed to an update that never started, as `main.rs` does after a failed install.
pub(crate) fn update_did_not_start(user_data: &Path) {
    end_handed_over(user_data, &app_executable());
}
