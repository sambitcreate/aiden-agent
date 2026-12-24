//! rust-only: main #1159 (renderer/components/workspace-terminal-provider.test.tsx), which this branch does not have yet.
//!
//! `prepareRestartHandoff` (main/index.ts:1188): Restart to update keeps the terminals.

use super::restart_asks::with_an_update_ready;
use super::*;
use aiden_desktop::terminal::TERMINAL_NEW_TAB_KEY;

use crate::terminal::hosting::{host_terminals, is_running, open_terminal, run, shells, update_did_not_start};
use crate::terminal::terminal_output_text;

fn restart_into_the_update(app: &mut AppHarness) {
    app.click_key(UPDATE_TOAST_RESTART_KEY);
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
    assert!(post_exit_update_armed(app.state()));
}

/// rust-only: main has this case at the daemon only (terminal.test.ts:2066); this is the whole app.
#[test]
fn a_terminal_is_open_again_after_an_update_restarts_aiden() {
    let (mut app, _fixture) = with_an_update_ready();
    host_terminals(&mut app);
    let shell = open_terminal(&mut app);
    run(&mut app, "kept=yes; echo $((40+2))-before", "42-before");
    restart_into_the_update(&mut app);

    let mut app = app.relaunch();
    assert!(is_running(shell), "it waits for the next app");
    host_terminals(&mut app);
    app.wait_until("the terminal back", |a| shells(a) == [shell]);
    assert!(app.state().terminal.is_open(), "the drawer opens with it");
    app.wait_until("its screen", |a| terminal_output_text(a).contains("42-before"));
    run(&mut app, "echo kept-$kept", "kept-yes");

    drop(app);
    assert!(!is_running(shell), "a plain quit ends it");
}

/// `runShutdownAndQuit` (main/index.ts:1382): the installer did not start, so nobody comes for them.
#[test]
fn a_terminal_ends_when_the_update_does_not_start() {
    let (mut app, _fixture) = with_an_update_ready();
    host_terminals(&mut app);
    let shell = open_terminal(&mut app);
    restart_into_the_update(&mut app);
    let app = app.relaunch_with(|profile| {
        assert!(is_running(shell));
        update_did_not_start(&profile.paths.user_data);
        assert!(!is_running(shell));
    });
    assert!(app.state().terminal.panes.is_empty());
}

/// rust-only: main #1159 "reattach surfaces real attach errors (e.g. 8-session cap) while skipping benign unavailable races and detaching cancelled attaches"
#[test]
fn terminals_past_the_window_limit_say_why_they_are_missing() {
    let (mut app, _fixture) = with_an_update_ready();
    host_terminals(&mut app);
    open_terminal(&mut app);
    for count in 2..=8 {
        app.click_key(TERMINAL_NEW_TAB_KEY);
        app.wait_until("another shell", |a| shells(a).len() == count);
    }
    let kept = shells(&app);
    restart_into_the_update(&mut app);

    // The next app already has a terminal open when the old ones arrive.
    let mut app = app.relaunch();
    let new = open_terminal(&mut app);
    let shown = app.state().terminal.active_pane_id;
    host_terminals(&mut app);
    app.wait_until("the reason", |a| a.has_text("A maximum of 8 terminal sessions can be open at once."));
    app.wait_until("as many as fit", |a| shells(a).len() == 8);
    assert_eq!(shells(&app)[..7], kept[..7], "the old ones come first");
    assert_eq!(shells(&app)[7], new);
    assert_eq!(app.state().terminal.active_pane_id, shown, "and the open one stays in front");
    assert!(is_running(kept[7]), "the last one waits out of sight");
    drop(app);
    assert!(!kept.iter().any(|shell| is_running(*shell)));
}
