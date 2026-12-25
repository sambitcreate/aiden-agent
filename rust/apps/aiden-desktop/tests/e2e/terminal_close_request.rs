//! port-of: renderer/lib/terminal-close-request.test.tsx
//!
//! The Rust check answers inside the click that asked for it (it reads the process table, and
//! watches a just-typed command for at most 100 ms), so another click, a closed drawer or the
//! shell's own end cannot overtake it. The TS cases about late answers have nothing to run against
//! here (see the ledger's exclusions).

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
    assert_eq!(pane_ids(&app), [ids[1]]);
    assert_eq!(question(&app), None);

    start_sleeping(&mut app, ids[1]);
    click_close(&mut app, ids[1]);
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
    click_close(&mut app, id);
    assert!(question(&app).is_some());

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
    app.h.update(|s, tx| s.terminal_request_close_pane(id, "Terminal 1".to_owned(), tx));
    assert_eq!(pane_ids(&app), [id]);
    assert_eq!(question(&app), Some((id, "sleep".to_owned())));

    app.h.update(|s, tx| s.terminal_dismiss_close(tx));
    assert_eq!(question(&app), None);
    // After the question is gone, a click checks afresh.
    app.h.update(|s, tx| s.terminal_request_close_pane(id, "Terminal 1".to_owned(), tx));
    assert!(pane_ids(&app).is_empty());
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
