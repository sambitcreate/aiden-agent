//! rust-only: the terminal's screens are retained islands. What a program prints, the cursor's
//! blink and typed keys redraw one screen without running the window's view, while everything
//! around the screens, a screen reader and the input method still get what they need.

use std::cell::Cell;

use aiden_core::Platform;
use aiden_desktop::terminal::{
    TERMINAL_ADD_TO_CHAT_KEY, TERMINAL_FIND_COUNT_KEY, TERMINAL_FIND_INPUT_KEY, TERMINAL_INPUT_KEY,
    TERMINAL_SPLIT_H_KEY, TERMINAL_TOGGLE_KEY,
};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_terminal::retained::{IME_SETTLE_MS, TERMINAL_IME_KEY};
use rune::Ime;

/// How often the window's view ran, and what the islands did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Drawn {
    views: u64,
    splices: u64,
    fallbacks: u64,
}

fn drawn(app: &AppHarness) -> Drawn {
    let stats = app.h.rt.retained_stats();
    Drawn { views: app.h.rt.core().commit.view_commits(), splices: stats.splices, fallbacks: stats.fallbacks }
}

/// An open terminal whose shell waits for input, with a steady cursor.
fn open_terminal() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    motion(&mut app, false);
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("the shell to wait for input", |a| {
        a.state().terminal.panes.first().is_some_and(|pane| pane.with_screen(|vt| vt.is_bracketed_paste()))
    });
    quiet(&mut app);
    app
}

fn motion(app: &mut AppHarness, on: bool) {
    app.h.rt.set_system_reduced_motion(!on);
    app.h.update(|s, _| {
        s.system_reduced_motion = !on;
        s.apply_appearance();
        let now = s.now();
        s.terminal.reset_cursor_blink(now);
    });
    app.pump();
}

/// Lets the shell finish what it prints and the window finish its animations.
fn quiet(app: &mut AppHarness) {
    let seen = Cell::new((0, 0));
    app.wait_until("the shell to stop printing", |a| {
        let now = a.state().terminal.panes.iter().map(|pane| pane.revision()).sum::<u64>();
        let (before, still) = seen.get();
        seen.set((now, if now == before { still + 1 } else { 0 }));
        seen.get().1 >= 40
    });
}

/// Output lands in a pane as its reader thread writes it: no handler runs.
fn print(app: &mut AppHarness, pane: usize, text: &str) {
    app.h.rt.state.terminal.panes[pane].with_screen_mut(|vt| {
        vt.write_bytes(text.as_bytes(), 0);
    });
}

fn output(app: &AppHarness, pane: usize) -> String {
    let id = app.state().terminal.panes[pane].id;
    app.h.by_key(&format!("terminal-output-{id}")).and_then(|n| n.info.text).unwrap_or_default()
}

#[test]
fn printed_lines_redraw_one_screen_and_leave_the_window_alone() {
    let _verify = rune::memo::verify::guard_region_verify(rune::memo::MemoVerifyMode::WARN);
    let mut app = open_terminal();
    app.click_key(TERMINAL_SPLIT_H_KEY);
    app.wait_until("the second shell", |a| {
        a.state().terminal.panes.get(1).is_some_and(|pane| pane.with_screen(|vt| vt.is_bracketed_paste()))
    });
    quiet(&mut app);

    let before = drawn(&app);
    for line in 0..30 {
        print(&mut app, 0, &format!("\r\nprinted {line}"));
        app.pump();
    }
    let after = drawn(&app);
    assert_eq!(after, Drawn { splices: before.splices + 30, ..before }, "one splice a line and no view");
    assert!(output(&app, 0).contains("printed 29"), "{}", output(&app, 0));
    assert!(!output(&app, 1).contains("printed"));
    assert_eq!(app.h.rt.verify_retained_regions(), Vec::<String>::new());

    // Nothing printed, nothing drawn.
    let idle: Vec<bool> = (0..20).map(|_| app.poll_idle()).collect();
    assert_eq!(idle, [false; 20]);
}

#[test]
fn the_cursor_blinks_in_its_screen_and_rests_while_another_field_has_the_focus() {
    let mut app = open_terminal();
    motion(&mut app, true);
    quiet(&mut app);
    let before = drawn(&app);
    // Frame by frame: `advance_clock` moves the app's clock past every blink at once.
    for _ in 0..188 {
        app.pump();
    }
    let after = drawn(&app);
    assert!((5..=7).contains(&(after.splices - before.splices)), "twice a second: {before:?} -> {after:?}");
    assert_eq!((after.views, after.fallbacks), (before.views, before.fallbacks), "{before:?} -> {after:?}");

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    quiet(&mut app);
    let before = app.h.rt.retained_stats();
    let idle: Vec<bool> = (0..60).map(|_| app.poll_idle()).collect();
    assert_eq!(idle, [false; 60]);
    assert_eq!(app.h.rt.retained_stats(), before, "a steady cursor asks for nothing");
}

#[test]
fn typed_keys_reach_the_shell_without_running_the_view() {
    let mut app = open_terminal();
    assert_eq!(app.h.focused().as_deref(), Some(TERMINAL_INPUT_KEY));
    let before = drawn(&app);
    for key in ["e", "c", "h", "o"] {
        app.press(key);
    }
    app.wait_until("the shell's echo", |a| output(a, 0).contains("echo"));
    let after = drawn(&app);
    assert_eq!((after.views, after.fallbacks), (before.views, before.fallbacks), "{before:?} -> {after:?}");
    assert!(after.splices > before.splices);
}

#[test]
fn what_stands_around_the_screens_follows_the_output() {
    let mut app = open_terminal();
    print(&mut app, 0, "\r\nneedle one\r\n");
    app.pump();

    // A selection made in the screen offers "Add to chat", which is outside it.
    assert!(app.h.by_key(TERMINAL_ADD_TO_CHAT_KEY).is_none());
    app.h.rt.state.terminal.panes[0].with_screen_mut(|vt| vt.select_all());
    app.pump();
    assert!(app.h.by_key(TERMINAL_ADD_TO_CHAT_KEY).is_some(), "the selection's button shows");

    // The find bar counts matches that arrive while it is open.
    app.h.update(|s, tx| {
        s.terminal.panes[0].with_screen_mut(|vt| s.terminal.find.open(vt));
        s.terminal.find_edit.text = "needle".to_owned();
        tx.focus(TERMINAL_FIND_INPUT_KEY, true);
    });
    let count = |a: &AppHarness| a.h.by_key(TERMINAL_FIND_COUNT_KEY).and_then(|n| n.info.text).unwrap_or_default();
    app.wait_until("the first match", |a| count(a) == "1 of 1");
    print(&mut app, 0, "needle two\r\n");
    app.wait_until("the match that arrived", |a| count(a).ends_with("of 2"));
}

#[test]
fn a_screen_reader_gets_the_screens_as_part_of_the_window() {
    let mut app = open_terminal();
    let id = app.state().terminal.panes[0].id;
    let island = format!("terminal-island-{id}");
    assert!(app.h.by_key(&island).is_some());

    app.h.rt.state.shell.a11y_active = true;
    app.pump();
    assert!(app.h.by_key(&island).is_none(), "no island while the screen reader is on");
    let before = drawn(&app);
    print(&mut app, 0, "\r\nread this aloud");
    app.pump();
    let after = drawn(&app);
    assert_eq!((after.views, after.splices), (before.views + 1, before.splices), "{before:?} -> {after:?}");
    let log = app.role("log", "Terminal output").expect("the screen is a labelled log");
    assert!(log.info.text.unwrap_or_default().contains("read this aloud"));

    app.h.rt.state.shell.a11y_active = false;
    app.pump();
    assert!(app.h.by_key(&island).is_some(), "and back in its island after");
    assert!(output(&app, 0).contains("read this aloud"));
}

#[test]
fn the_input_method_composes_at_the_cursor_and_its_text_reaches_the_shell() {
    let mut app = open_terminal();
    let caret = |a: &AppHarness| a.h.by_key(TERMINAL_IME_KEY).map(|n| n.info.rect);

    // On macOS an input method would turn a held key into the accent menu.
    app.with_app(|s| s.env.platform = Platform::MacOs);
    app.pump();
    assert_eq!(caret(&app), None);

    app.with_app(|s| s.env.platform = Platform::Linux);
    app.pump();
    app.pump();
    let placed = caret(&app).expect("the caret is on the cursor");
    let area = app.h.rt.ime_area().expect("the window takes composed text");
    assert!((area[0] - placed[0]).abs() < 1.0 && (area[1] - placed[1]).abs() < 1.0, "{area:?} vs {placed:?}");

    // Composed text is typed whole; while it is composed the shell gets nothing.
    let mut taken = Vec::new();
    app.h.update(|s, tx| {
        taken.push(aiden_desktop::terminal::on_ime(s, &Ime::Commit("héllo 日本".to_owned()), tx));
    });
    assert_eq!(taken, [true]);
    app.wait_until("the shell's echo", |a| output(a, 0).contains("héllo"));

    // The caret follows once the cursor rests, not on every line.
    quiet(&mut app);
    app.advance_clock(IME_SETTLE_MS as u64 * 2);
    let rested = caret(&app).expect("still composing");
    assert!(rested[0] > placed[0], "the caret moved with what was typed: {placed:?} -> {rested:?}");
    let before = drawn(&app);
    for line in 0..5 {
        print(&mut app, 0, &format!("\r\nline {line}"));
        app.pump();
    }
    assert_eq!(drawn(&app).views, before.views, "output alone never moves it");
    app.advance_clock(IME_SETTLE_MS as u64 * 2);
    assert_eq!(drawn(&app).views, before.views + 1, "it moves once");
    assert!(!app.poll_idle(), "and then rests");

    // Another field takes over the input method.
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.pump();
    app.pump();
    assert_eq!(caret(&app), None);
    app.h.update(|s, tx| {
        taken.push(aiden_desktop::terminal::on_ime(s, &Ime::Commit("no".to_owned()), tx));
    });
    assert_eq!(taken, [true, false], "the terminal leaves the composer's text alone");
}
