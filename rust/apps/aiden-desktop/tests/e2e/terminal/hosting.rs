//! Written from main #1159 (renderer/components/workspace-terminal-provider.test.tsx).
//!
//! Terminals whose shells run in `aiden-pty`, through the app: they stay when the window shows
//! another workspace or restarts for an update, and end with a plain quit.
//!
//! port-of: renderer/components/workspace-terminal-provider.test.tsx

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::terminal::{TERMINAL_INPUT_KEY, TERMINAL_NEW_TAB_KEY, TERMINAL_TOGGLE_KEY};
use aiden_desktop::workspaces::set_active_draft_workspace;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_feature_terminal::TERMINAL_CLOSE_DIALOG_KEY;

use super::terminal_output_text;

/// The app's executable, which its helper is built beside. Built once: each build puts the helper's
/// file there anew, and another test's terminal that starts in that moment finds none and runs without it.
pub(crate) fn app_executable() -> PathBuf {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT.get_or_init(build_helper).clone()
}

fn build_helper() -> PathBuf {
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

/// Two workspaces, and terminals in the helper.
fn hosted() -> AppHarness {
    launched(Options::default().with_workspace("Website").with_workspace("Docs").with_executable(app_executable()))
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

/// ts: switching workspaces detaches active sessions so fallback PTYs close and daemon PTYs release cap slots
#[test]
fn terminals_keep_running_behind_another_workspace_and_come_back() {
    let other = format!("{E2E_WORKSPACE_ID}-2");
    let mut app = hosted();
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
    assert_eq!(crate::terminal::close_workspace_and_wait(&mut app, &other), Ok(()));
    assert!(!is_running(docs));

    // And a plain quit ends every one, shown or not.
    show_workspace(&mut app, &other);
    app.wait_until("the drawer to close again", |a| a.state().terminal.panes.is_empty());
    let mut app = app.relaunch();
    assert!(!both.iter().any(|shell| is_running(*shell)));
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
    let mut app = hosted();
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

/// `removeExited` (workspace-terminal-provider.tsx:160).
#[test]
fn a_tab_goes_with_its_shell() {
    for mut app in [hosted(), launched(Options::default().with_workspace("Website"))] {
        let first = open_terminal(&mut app);
        app.click_key(TERMINAL_NEW_TAB_KEY);
        app.wait_until("a second shell", |a| shells(a).len() == 2);
        let before = app.state().toasts.ids();
        app.h.focus(TERMINAL_INPUT_KEY);
        app.type_text("exit");
        app.press("Enter");
        app.wait_until("its tab to go", |a| a.state().terminal.panes.len() == 1);
        assert_eq!(shells(&app), [first]);
        let left = app.state().terminal.panes[0].id;
        assert_eq!(app.state().terminal.active_pane_id, Some(left), "the other tab is in front");
        assert_eq!(app.state().terminal.layout_ids, [left]);
        run(&mut app, "echo $((40+3))-typed", "43-typed");

        app.type_text("exit");
        app.press("Enter");
        app.wait_until("the last tab to go", |a| a.state().terminal.panes.is_empty());
        assert_eq!(app.state().toasts.ids(), before, "a shell that ends is no error");
        app.click_key(TERMINAL_TOGGLE_KEY);
        app.wait_until("the drawer to close", |a| !a.state().terminal.is_visible());
        let next = open_terminal(&mut app);
        assert!(next != first && is_running(next), "opening it again starts a shell");
        run(&mut app, "echo $((40+4))-again", "44-again");
    }
}

/// The question to close a tab goes with the tab when its program ends first.
#[test]
fn a_tab_that_ends_under_its_close_question_takes_the_question_along() {
    let mut app = hosted();
    open_terminal(&mut app);
    app.h.focus(TERMINAL_INPUT_KEY);
    app.type_text("while [ ! -e go ] && [ -d \"$PWD\" ]; do sleep 0.2; done; exit");
    app.press("Enter");
    app.wait_until("the program", |a| a.state().terminal.panes[0].foreground_command().is_some());
    let pane = app.state().terminal.panes[0].id;
    app.click_key(&format!("terminal-close-tab-{pane}"));
    app.wait_until("the question", |a| a.state().terminal.pending_close.is_some());
    std::fs::write(app.workspace_dir().join("go"), "").expect("go");
    app.wait_until("the tab to go", |a| a.state().terminal.panes.is_empty());
    assert!(app.state().terminal.pending_close.is_none());
    app.wait_until("the question to go", |a| a.h.by_key(TERMINAL_CLOSE_DIALOG_KEY).is_none());
}

/// The running helper, as it registered itself.
fn registration(user_data: &Path) -> serde_json::Value {
    let registration = std::fs::read_dir(user_data.join("pty-helper"))
        .expect("the helper's folder")
        .flatten()
        .find_map(|entry| std::fs::read(entry.path().join("service.json")).ok())
        .expect("a running helper");
    serde_json::from_slice(&registration).expect("its registration")
}

pub(crate) fn helper_pid(user_data: &Path) -> u32 {
    registration(user_data)["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).expect("its process")
}

pub(crate) fn signal(signal: &str, pid: u32) {
    let sent = Command::new("/bin/kill").args([signal, &pid.to_string()]).status().expect("kill");
    assert!(sent.success(), "{signal} for {pid}");
}

/// Nobody can reach the helper until the answer is called.
pub(crate) fn hide_helper(user_data: &Path) -> impl FnOnce() + use<> {
    let registration = registration(user_data);
    let socket = PathBuf::from(registration["socket"].as_str().expect("its socket"));
    let aside = socket.with_extension("aside");
    std::fs::rename(&socket, &aside).expect("hide the socket");
    move || std::fs::rename(&aside, &socket).expect("bring the socket back")
}
