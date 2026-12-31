//! Written from main #1159 (renderer/components/workspace-terminal-provider.test.tsx).
//!
//! `prepareRestartHandoff` (main/index.ts:1188): Restart to update keeps the terminals.
//!
//! port-of: renderer/components/workspace-terminal-provider.test.tsx

use super::restart_asks::with_an_update_for;
use super::*;
use aiden_desktop::terminal::{TERMINAL_INPUT_KEY, TERMINAL_NEW_TAB_KEY};
use aiden_desktop::view::COMPOSER_INPUT_KEY;

use crate::design_live_styles::helpers::poll_until;
use crate::terminal::hosting::{
    app_executable, helper_pid, hide_helper, is_running, open_terminal, run, shells, signal,
};
use crate::terminal::terminal_output_text;

fn with_an_update_ready() -> (AppHarness, tempfile::TempDir) {
    let options = Options::default().with_workspace("Aiden E2E workspace").with_executable(app_executable());
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    with_an_update_for(app)
}

fn restart_into_the_update(app: &mut AppHarness) {
    app.click_key(UPDATE_TOAST_RESTART_KEY);
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
    assert!(post_exit_update_armed(app.state()));
}

/// The update is not a real one, so only a stand-in for its installer can start the next app.
fn restart_with_an_installer_that_works(app: &mut AppHarness) {
    restart_into_the_update(app);
    app.post_exit_update().arm_custom(Box::new(|| {}));
}

/// rust-only: main has this case at the daemon only (terminal.test.ts:2066); this is the whole app.
#[test]
fn a_terminal_is_open_again_after_an_update_restarts_aiden() {
    let (mut app, _fixture) = with_an_update_ready();
    let shell = open_terminal(&mut app);
    run(&mut app, "kept=yes; echo $((40+2))-before", "42-before");
    restart_with_an_installer_that_works(&mut app);

    let mut app = app.relaunch();
    assert!(is_running(shell), "it waits for the next app");
    // The app asks the helper, another program, which answers in its own time.
    poll_until(&mut app, 30, "the terminal back", |a| shells(a) == [shell]);
    assert!(app.state().terminal.is_open(), "the drawer opens with it");
    app.wait_until("its screen", |a| terminal_output_text(a).contains("42-before"));
    run(&mut app, "echo kept-$kept", "kept-yes");

    drop(app);
    assert!(!is_running(shell), "a plain quit ends it");
}

/// rust-only: main gives the helper 5 s to say where the shells are, and then ends them all.
#[test]
fn a_terminal_survives_an_update_while_its_helper_is_busy() {
    let (mut app, _fixture) = with_an_update_ready();
    let shell = open_terminal(&mut app);
    run(&mut app, "echo $((40+2))-before", "42-before");
    restart_with_an_installer_that_works(&mut app);
    let helper = helper_pid(&app.paths().user_data);
    signal("-STOP", helper);
    let busy = std::thread::spawn(move || {
        std::thread::park_timeout(std::time::Duration::from_secs(6));
        signal("-CONT", helper);
    });
    let mut app = app.relaunch();
    busy.join().expect("the helper goes on");
    assert!(is_running(shell), "it waits for the next app");
    app.wait_until("the terminal back", |a| shells(a) == [shell]);
    app.wait_until("its screen", |a| terminal_output_text(a).contains("42-before"));
}

/// `runShutdownAndQuit` (main/index.ts:1382): the installer did not start, so nobody comes for them.
#[test]
fn a_terminal_ends_when_the_update_does_not_start() {
    let (mut app, _fixture) = with_an_update_ready();
    let shell = open_terminal(&mut app);
    restart_into_the_update(&mut app);
    let app = app.relaunch_with(|_| assert!(!is_running(shell)));
    assert!(app.state().terminal.panes.is_empty());
}

/// ts: reattach surfaces real attach errors (e.g. 8-session cap) while skipping benign unavailable races and detaching cancelled attaches
#[test]
fn terminals_past_the_window_limit_say_why_they_are_missing() {
    let (mut app, _fixture) = with_an_update_ready();
    open_terminal(&mut app);
    for count in 2..=8 {
        app.click_key(TERMINAL_NEW_TAB_KEY);
        app.wait_until("another shell", |a| shells(a).len() == count);
    }
    let kept = shells(&app);
    restart_with_an_installer_that_works(&mut app);

    // The next app already has a terminal open when the old ones arrive.
    let mut show: Option<Box<dyn FnOnce()>> = None;
    let mut app = app.relaunch_with(|profile| show = Some(Box::new(hide_helper(&profile.paths.user_data))));
    let new = open_terminal(&mut app);
    let shown = app.state().terminal.active_pane_id;
    app.h.focus(COMPOSER_INPUT_KEY);
    show.take().expect("hidden")();
    app.wait_until("the reason", |a| a.has_text("A maximum of 8 terminal sessions can be open at once."));
    app.wait_until("as many as fit", |a| shells(a).len() == 8);
    assert_eq!(shells(&app)[..7], kept[..7], "the old ones come first");
    assert_eq!(shells(&app)[7], new);
    assert_eq!(app.state().terminal.active_pane_id, shown, "and the open one stays in front");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY), "and nobody's typing is interrupted");
    assert!(is_running(kept[7]), "the last one waits out of sight");
    drop(app);
    assert!(!kept.iter().any(|shell| is_running(*shell)));
}

/// rust-only: main's drawer takes the focus whenever sessions come back (terminal-drawer.tsx:269).
#[test]
fn terminals_that_come_back_do_not_interrupt_someone_typing() {
    let (mut app, _fixture) = with_an_update_ready();
    let shell = open_terminal(&mut app);
    restart_with_an_installer_that_works(&mut app);
    let mut show: Option<Box<dyn FnOnce()>> = None;
    let mut app = app.relaunch_with(|profile| show = Some(Box::new(hide_helper(&profile.paths.user_data))));
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("half a tho");
    show.take().expect("hidden")();
    app.wait_until("the terminal back", |a| shells(a) == [shell]);
    assert!(app.state().terminal.is_open());
    app.type_text("ught");
    assert_eq!(app.state().composer.edit.text, "half a thought");
    assert_ne!(app.h.focused().as_deref(), Some(TERMINAL_INPUT_KEY));
}

/// Until the last app's terminals have all arrived, any workspace may have one.
#[test]
fn a_silent_helper_keeps_every_workspace_in_use() {
    let (mut app, _fixture) = with_an_update_ready();
    let shell = open_terminal(&mut app);
    restart_with_an_installer_that_works(&mut app);
    let mut show: Option<Box<dyn FnOnce()>> = None;
    let mut app = app.relaunch_with(|profile| show = Some(Box::new(hide_helper(&profile.paths.user_data))));
    let remove = |app: &mut AppHarness| crate::terminal::close_workspace_and_wait(app, "another-workspace");
    assert!(remove(&mut app).is_err(), "the helper may have a shell there");
    assert!(is_running(shell));
    show.take().expect("hidden")();
    app.wait_until("the terminal back", |a| shells(a) == [shell]);
    assert_eq!(remove(&mut app), Ok(()));
}
