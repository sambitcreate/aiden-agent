//! port-of: renderer/lib/terminal-close-request.test.tsx
//!
//! The check runs beside the window, and its answer comes with a later event: clicks made in one step here
//! all come before any answer.

use aiden_desktop::terminal::{TERMINAL_INPUT_KEY, TERMINAL_NEW_TAB_KEY, TERMINAL_TOGGLE_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_terminal::TerminalHost as _;

fn open_terminal() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    app.click_key(TERMINAL_TOGGLE_KEY);
    prompt_shown(&mut app);
    app
}

/// Waits until the active pane's shell has drawn something.
fn prompt_shown(app: &mut AppHarness) {
    app.wait_until("a shell prompt", |a| {
        let terminal = &a.state().terminal;
        terminal.panes.iter().find(|pane| Some(pane.id) == terminal.active_pane_id).is_some_and(|pane| {
            pane.with_screen(|vt| vt.visible_rows().iter().any(|row| !row.text().trim().is_empty()))
        })
    });
}

fn pane_ids(app: &AppHarness) -> Vec<usize> {
    app.state().terminal.panes.iter().map(|pane| pane.id).collect()
}

/// Runs `sleep` in the active pane and waits until it is the pane's foreground program.
fn start_sleeping(app: &mut AppHarness, pane_id: usize) {
    app.h.focus(TERMINAL_INPUT_KEY);
    app.type_text("sleep 300");
    app.press("Enter");
    for _ in 0..400 {
        let command = app.with_app(|s| {
            s.terminal.panes.iter_mut().find(|p| p.id == pane_id).and_then(|p| p.check_foreground_command_now())
        });
        if command.as_deref() == Some("sleep") {
            return;
        }
        app.try_wait_until(50, &|_| false);
    }
    panic!("sleep never reached the foreground");
}

fn click_close(app: &mut AppHarness, pane_id: usize) {
    app.click_key(&format!("terminal-close-tab-{pane_id}"));
}

/// Clicks on the close buttons of `panes`, one after the other, before any check can answer.
fn request_close(app: &mut AppHarness, panes: &[usize]) {
    app.h.update(|s, tx| {
        for pane in panes {
            s.terminal_request_close_pane(*pane, format!("Terminal {pane}"), tx);
        }
    });
}

/// Gives every check that may still run the time to answer.
fn checks_over(app: &mut AppHarness) {
    app.try_wait_until(600, &|_| false);
}

/// Two open terminals.
fn open_two() -> (AppHarness, [usize; 2]) {
    let mut app = open_terminal();
    app.click_key(TERMINAL_NEW_TAB_KEY);
    prompt_shown(&mut app);
    let ids = pane_ids(&app);
    let [first, second] = ids[..] else { panic!("two terminals: {ids:?}") };
    (app, [first, second])
}

/// The terminal and program the open question is about.
fn question(app: &AppHarness) -> Option<(usize, String)> {
    app.state().terminal.pending_close.as_ref().map(|pending| (pending.pane_id, pending.command.clone()))
}

/// ts: closing an idle terminal closes it, and a busy one asks first
#[test]
fn closing_an_idle_terminal_closes_it_and_a_busy_one_asks_first() {
    let mut app = open_terminal();
    app.click_key(TERMINAL_NEW_TAB_KEY);
    prompt_shown(&mut app);
    let ids = pane_ids(&app);
    assert_eq!(ids.len(), 2);
    click_close(&mut app, ids[0]);
    app.wait_until("the idle terminal to close", |a| pane_ids(a) == [ids[1]]);
    assert_eq!(question(&app), None);

    start_sleeping(&mut app, ids[1]);
    click_close(&mut app, ids[1]);
    app.wait_until("the question", |a| question(a).is_some());
    assert_eq!(question(&app), Some((ids[1], "sleep".to_owned())));
    assert_eq!(pane_ids(&app), [ids[1]], "still running behind its question");
    app.click_button("Close terminal");
    assert_eq!(question(&app), None);
    assert!(pane_ids(&app).is_empty());
}

/// ts: a second click while the first check runs, or while its question is open, does nothing
#[test]
fn a_second_click_while_its_question_is_open_does_nothing() {
    use aiden_desktop::terminal::TerminalHost as _;
    let mut app = open_terminal();
    let id = pane_ids(&app)[0];
    start_sleeping(&mut app, id);
    // Two clicks before the first check answers ask once.
    request_close(&mut app, &[id, id]);
    app.wait_until("the question", |a| question(a).is_some());
    checks_over(&mut app);

    // The program ends behind the question; the click that reaches the tab now must neither
    // close it under the question nor ask again.
    let pane_is_idle = |s: &mut aiden_desktop::App| {
        s.terminal.panes.iter_mut().find(|p| p.id == id).and_then(|p| p.check_foreground_command_now()).is_none()
    };
    app.h.update(|s, _| {
        if let Some(pane) = s.terminal.panes.iter_mut().find(|p| p.id == id) {
            pane.write_input(b"\x03");
        }
    });
    for _ in 0..400 {
        if app.with_app(pane_is_idle) {
            break;
        }
        app.try_wait_until(50, &|_| false);
    }
    assert!(app.with_app(pane_is_idle), "sleep ended");
    request_close(&mut app, &[id]);
    checks_over(&mut app);
    assert_eq!(pane_ids(&app), [id]);
    assert_eq!(question(&app), Some((id, "sleep".to_owned())));

    app.h.update(|s, tx| s.terminal_dismiss_close(tx));
    assert_eq!(question(&app), None);
    // After the question is gone, a click checks afresh.
    request_close(&mut app, &[id]);
    app.wait_until("the idle terminal to close", |a| pane_ids(a).is_empty());
}

/// ts: a failed check closes the terminal, as there is no program to protect
#[test]
fn a_failed_check_closes_the_terminal_as_there_is_no_program_to_protect() {
    let mut app = open_terminal();
    let id = pane_ids(&app)[0];
    app.h.focus(TERMINAL_INPUT_KEY);
    app.type_text("exit 3");
    app.press("Enter");
    // The click comes before the window has noticed that the shell ended.
    let ended = |a: &AppHarness| {
        a.state().terminal.panes.iter().all(|pane| pane.phase() == aiden_terminal::pty::TerminalPhase::Exited)
    };
    let watch = aiden_e2e::Stopwatch::start();
    while !ended(&app) {
        assert!(!watch.passed(std::time::Duration::from_secs(20)), "the shell did not end");
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    app.h.update(|s, tx| s.terminal_request_close_pane(id, "Terminal 1".to_owned(), tx));
    assert_eq!(question(&app), None);
    assert!(pane_ids(&app).is_empty());
}

/// ts: a slow check for one terminal never takes over the question about another
#[test]
fn a_slow_check_for_one_terminal_never_takes_over_the_question_about_another() {
    let (mut app, [first, second]) = open_two();
    start_sleeping(&mut app, second);
    app.h.update(|s, tx| s.terminal_select_pane(first, tx));
    app.pump();
    start_sleeping(&mut app, first);
    request_close(&mut app, &[first, second]);
    app.wait_until("the question", |a| question(a).is_some());
    checks_over(&mut app);
    assert_eq!(question(&app), Some((second, "sleep".to_owned())));
    assert_eq!(pane_ids(&app), [first, second]);
}

/// ts: a superseded check that finds nothing running does not close its terminal
#[test]
fn a_superseded_check_that_finds_nothing_running_does_not_close_its_terminal() {
    let (mut app, [first, second]) = open_two();
    request_close(&mut app, &[first, second]);
    app.wait_until("the second terminal to close", |a| !pane_ids(a).contains(&second));
    checks_over(&mut app);
    assert_eq!(pane_ids(&app), [first]);
}

/// ts: clicking a tab again after a newer click superseded its check starts a fresh check
#[test]
fn clicking_a_tab_again_after_a_newer_click_superseded_its_check_starts_a_fresh_check() {
    let (mut app, [first, second]) = open_two();
    request_close(&mut app, &[first, second, first]);
    app.wait_until("the first terminal to close", |a| !pane_ids(a).contains(&first));
    checks_over(&mut app);
    assert_eq!(pane_ids(&app), [second]);
    assert_eq!(question(&app), None);
}

/// ts: a check still running when the drawer goes away closes nothing and asks nothing
#[test]
fn a_check_still_running_when_the_drawer_goes_away_closes_nothing_and_asks_nothing() {
    let (mut app, [first, second]) = open_two();
    start_sleeping(&mut app, second);
    request_close(&mut app, &[second]);
    app.click_key(TERMINAL_TOGGLE_KEY);
    checks_over(&mut app);
    assert_eq!(question(&app), None);
    assert_eq!(pane_ids(&app), [first, second]);
}

/// ts: a check that finishes after its terminal ended is ignored
#[test]
fn a_check_that_finishes_after_its_terminal_ended_is_ignored() {
    let (mut app, [first, second]) = open_two();
    start_sleeping(&mut app, second);
    app.h.update(|s, tx| {
        s.terminal_request_close_pane(second, "Terminal 2".to_owned(), tx);
        s.terminal.panes.retain(|pane| pane.id != second);
    });
    checks_over(&mut app);
    assert_eq!(question(&app), None);
    assert_eq!(pane_ids(&app), [first]);
}
