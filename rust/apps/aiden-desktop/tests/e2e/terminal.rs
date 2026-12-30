//! port-of: tests/e2e/terminal.spec.ts
//!
//! Workspace terminal drawer in `aiden-desktop`: real interactive PTY, F6/Shift+F6 area
//! navigation before terminal input (even with `model.change` bound to Shift+F6), Cmd+C/Ctrl+C
//! without emitting literal `c`, command execution and `<userData>/terminal-history/<sha256>.log`
//! persistence, clear view, inert closing transition, and horizontal split with settled height.

use aiden_core::OpenRequest;
use aiden_desktop::terminal::{
    DEFAULT_DRAWER_HEIGHT, MIN_DRAWER_HEIGHT, TERMINAL_CLEAR_KEY, TERMINAL_DRAWER_KEY, TERMINAL_FIND_BAR_KEY,
    TERMINAL_FIND_COUNT_KEY, TERMINAL_FIND_INPUT_KEY, TERMINAL_FIND_NEXT_KEY, TERMINAL_FIND_PREV_KEY,
    TERMINAL_HEIGHT_STORAGE_KEY, TERMINAL_HIDE_KEY, TERMINAL_INPUT_KEY, TERMINAL_NEW_TAB_KEY,
    TERMINAL_RESIZE_HANDLE_KEY, TERMINAL_SPLIT_H_KEY, TERMINAL_TOGGLE_KEY, TerminalHost, history_file_path,
};
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::CommandId;
use aiden_keymap::overrides::KeybindingMutation;

pub(crate) mod hosting;

/// `closeForWorkspaceAndWait(id)`, as a worktree's removal asks the window for it.
pub(crate) fn close_workspace_and_wait(app: &mut AppHarness, workspace_id: &str) -> Result<(), String> {
    aiden_terminal::pty::close_from_elsewhere(|| {
        app.pump();
        Ok(app.with_app(|s| s.terminal.close_workspace_to_wait(workspace_id)))
    })
}

pub(crate) fn terminal_output_text(app: &AppHarness) -> String {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == "log" && e.label.as_deref() == Some("Terminal output"))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The active shell has finished drawing its prompt and is blocked reading input: the cursor
/// sits right after the prompt's `% `/`$ `/`# `/`> ` and the shell has turned on bracketed paste
/// (zsh writes `CSI ?2004h` as the last bytes before it reads; readline writes it before the
/// prompt). Until then more output may land, and every output restarts the cursor blink.
fn shell_waits_for_input(app: &AppHarness) -> bool {
    let state = app.h.state();
    let Some(pane) = state.terminal.panes.iter().find(|pane| Some(pane.id) == state.terminal.active_pane_id) else {
        return false;
    };
    pane.with_screen(|vt| {
        let Some((col, row)) = vt.visible_cursor() else { return false };
        let Some(line) = vt.visible_rows().get(usize::from(row)).map(|line| line.text()) else { return false };
        // `text()` trims the prompt's trailing space: the cursor sits one cell past the sigil.
        vt.is_bracketed_paste() && line.chars().count() + 1 == usize::from(col) && line.ends_with(['%', '$', '#', '>'])
    })
}

/// The drawer element, inert or not (`page.locator(".terminal-drawer")`).
fn drawer_node(app: &AppHarness) -> Option<rune::ElementInfo> {
    app.h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.ends_with(TERMINAL_DRAWER_KEY)))
}

fn terminal_pane_heights(app: &AppHarness) -> Vec<f32> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("terminal-screen-")))
        .map(|e| e.rect[3])
        .collect()
}

/// ts: workspace terminal opens a real PTY, runs a shell command, and persists output
#[test]
fn workspace_terminal_opens_a_real_pty_runs_a_shell_command_and_persists_output() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    let workspace_id = app.h.state().workspaces.iter().find(|w| !w.no_workspace).expect("workspace").id.clone();
    app.finish_lm_studio_onboarding();

    // Open the terminal drawer from the "Show terminal" button.
    let toggle = app.button("Show terminal").expect("Show terminal button");
    assert_eq!(toggle.key(), TERMINAL_TOGGLE_KEY);
    app.click_key(TERMINAL_TOGGLE_KEY);

    assert!(app.h.by_key(TERMINAL_DRAWER_KEY).is_some(), "terminal drawer should be open");
    assert!(app.has_text("Terminal 1"));
    assert!(app.h.by_key(TERMINAL_HIDE_KEY).is_some());
    assert_eq!(app.h.focused().as_deref(), Some(TERMINAL_INPUT_KEY));

    // Wait for the real shell's first prompt.
    app.wait_until("real PTY prompt rendered", |a| terminal_output_text(a).chars().any(|c| !c.is_whitespace()));

    // Area navigation (F6 / Shift+F6) runs before the terminal consumes keys.
    let press_f6 = |app: &mut AppHarness, shift: bool| {
        app.h
            .rt
            .key(rune::KeyEvent { key: rune::Key::Function(6), mods: rune::Mods { shift, ..rune::Mods::default() } });
        app.pump();
    };
    press_f6(&mut app, false);
    // `data-focus-region="sidebar"`: the focused element sits inside the sidebar region.
    let focused = app.h.focused().expect("F6 focuses something");
    let path = app.h.by_key(&focused).expect("focused element").info.path;
    assert!(
        path.split('/').any(|segment| segment == aiden_shell::sidebar::SIDEBAR_KEY),
        "F6 from terminal should move focus into the sidebar, got {path}",
    );

    app.h.focus(TERMINAL_INPUT_KEY);
    press_f6(&mut app, true);
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::view::COMPOSER_INPUT_KEY));

    // Binding model.change to Shift+F6 must NOT hijack Shift+F6 inside the terminal.
    app.h.update(|s, _| {
        aiden_desktop::menu::save_keybinding_override(
            s,
            KeybindingMutation::Bind {
                command_id: CommandId::ModelChange,
                binding: "Shift+F6".to_owned(),
                replace: true,
            },
        )
        .expect("bind model.change to Shift+F6");
    });
    app.h.focus(TERMINAL_INPUT_KEY);
    press_f6(&mut app, true);
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::view::COMPOSER_INPUT_KEY));
    assert!(app.h.by_key("model-popover").is_none(), "model picker must not open from terminal Shift+F6");

    // Disabling model.change still leaves Shift+F6 working.
    app.h.update(|s, _| {
        aiden_desktop::menu::save_keybinding_override(
            s,
            KeybindingMutation::SetDisabled { command_id: CommandId::ModelChange, disabled: true },
        )
        .expect("disable model.change");
    });
    app.h.focus(TERMINAL_INPUT_KEY);
    press_f6(&mut app, true);
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::view::COMPOSER_INPUT_KEY));
    app.h.focus(TERMINAL_INPUT_KEY);

    // With no selection, Cmd+C (macOS) / Ctrl+C (non-mac) must not send literal "c" into the command.
    app.press(if cfg!(target_os = "macos") { "cmd+c" } else { "ctrl+c" });

    app.type_text("echo $((314159+271828)); pwd");
    app.press("Enter");

    // Verify output persisted to `<userData>/terminal-history/<sha256(workspaceId)>.log`.
    let history_file = history_file_path(&app.paths().user_data, &workspace_id);
    let workspace_dir_str = workspace_dir.to_string_lossy().into_owned();
    app.wait_until("585987 persisted to terminal history log", |_a| {
        std::fs::read_to_string(&history_file)
            .is_ok_and(|text| text.contains("585987") && text.contains(&workspace_dir_str))
    });
    app.wait_until("585987 visible in Terminal output log", |a| terminal_output_text(a).contains("585987"));

    // Clear terminal view removes the visible output.
    app.click_key(TERMINAL_CLEAR_KEY);
    assert!(!terminal_output_text(&app).contains("585987"));

    // With reduced motion off, closing enters an inert exiting state with height > 0 before hiding.
    app.h.rt.set_system_reduced_motion(false);
    app.h.update(|s, _| {
        s.system_reduced_motion = false;
        s.apply_appearance();
    });
    app.pump();
    assert!(!app.h.state().applied.reduce_motion, "motion must be on for the exit transition");
    app.click_key(TERMINAL_HIDE_KEY);
    let closing_drawer = drawer_node(&app).expect("closing drawer still mounted during exit");
    assert!(closing_drawer.rect[3] > 0.0, "exiting drawer must still occupy space");
    assert!(closing_drawer.inert, "exiting drawer must be inert");

    // Advance past the 120ms close transition -> drawer hides and Show terminal returns.
    app.advance_clock(200);
    app.wait_until("terminal drawer hidden after close transition", |a| drawer_node(a).is_none());
    assert!(app.button("Show terminal").is_some());

    // Split panes fill the drawer, so they would follow its height animation. Reopening must
    // not resize them on every frame; they open at their settled size.
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.click_key(TERMINAL_SPLIT_H_KEY);
    assert_eq!(terminal_pane_heights(&app).len(), 2);
    app.click_key(TERMINAL_HIDE_KEY);
    app.advance_clock(200);
    app.wait_until("split drawer hidden after close transition", |a| drawer_node(a).is_none());

    app.click_key(TERMINAL_TOGGLE_KEY);
    let mut observed_heights = std::collections::BTreeSet::new();
    for _ in 0..10 {
        app.advance_clock(60);
        app.pump();
        for h in terminal_pane_heights(&app) {
            observed_heights.insert(h.round() as i32);
        }
    }
    assert_eq!(observed_heights.len(), 1, "reopened split panes must stay at one settled height: {observed_heights:?}");
}

#[test]
fn terminal_cursor_blink_respects_reduced_motion_and_links_open_only_on_explicit_click() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Terminal features"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    std::fs::write(workspace_dir.join("notes.txt"), "hello").unwrap();
    app.finish_lm_studio_onboarding();
    app.click_key(TERMINAL_TOGGLE_KEY);
    // Output restarts the blink (xterm.js restarts it on every cursor move), so the cadence is
    // only measurable once the real shell has drawn its prompt and blocked reading input.
    app.wait_until("the shell to wait for input", shell_waits_for_input);

    // Enable motion -> cursor blinks at 500 ms cadence.
    app.h.rt.set_system_reduced_motion(false);
    app.h.update(|s, _| {
        s.system_reduced_motion = false;
        s.apply_appearance();
        let now = s.now();
        s.terminal.reset_cursor_blink(now);
    });
    app.pump();
    assert!(app.h.state().terminal.cursor_on);
    assert_eq!(app.h.focused().as_deref(), Some(TERMINAL_INPUT_KEY), "the open terminal takes focus");
    app.advance_clock(550);
    app.pump();
    assert!(!app.h.state().terminal.cursor_on, "cursor should blink off after 500 ms");
    app.advance_clock(500);
    app.pump();
    assert!(app.h.state().terminal.cursor_on, "cursor should blink back on after 1000 ms");

    // Focus elsewhere: the cursor holds steady and no blink wakeup is scheduled (TS blinks only
    // while focused), so an open but unfocused terminal never wakes an idle app.
    app.advance_clock(500);
    app.pump();
    assert!(!app.h.state().terminal.cursor_on, "blinking off before focus leaves");
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.pump();
    assert!(app.h.state().terminal.cursor_on, "an unfocused terminal shows a steady cursor");
    assert!(aiden_desktop::terminal::next_wake_delay(app.h.state()).is_none());
    app.h.focus(TERMINAL_INPUT_KEY);
    app.pump();
    assert!(aiden_desktop::terminal::next_wake_delay(app.h.state()).is_some(), "refocused terminal blinks");
    // A background window never blinks either.
    app.h.rt.window_focus(false);
    app.pump();
    assert!(app.h.state().terminal.cursor_on);
    assert!(aiden_desktop::terminal::next_wake_delay(app.h.state()).is_none());
    app.h.rt.window_focus(true);
    app.pump();
    assert!(aiden_desktop::terminal::next_wake_delay(app.h.state()).is_some());

    // Turning on reduced motion keeps cursor steady on and clears blink wakeups.
    app.h.rt.set_system_reduced_motion(true);
    app.h.update(|s, _| {
        s.system_reduced_motion = true;
        s.apply_appearance();
    });
    app.pump();
    assert!(app.h.state().terminal.cursor_on);
    assert!(aiden_desktop::terminal::next_wake_delay(app.h.state()).is_none());

    // Write URL, workspace file path, and disallowed javascript: URI into the screen.
    app.h.update(|s, _| {
        if let Some(pane) = s.terminal.panes.first_mut() {
            pane.with_screen_mut(|vt| {
                vt.clear_view();
                vt.write_bytes(b"https://example.com/docs ./notes.txt javascript:alert(1) /tmp/evil.command", 0);
            });
        }
    });
    app.pump();
    // Never auto-opens.
    assert!(app.opener.requests().is_empty());

    // Explicit Cmd/Ctrl+click on the URL opens through external opener.
    let link_mods = if cfg!(target_os = "macos") {
        rune::Mods { cmd: true, ..rune::Mods::default() }
    } else {
        rune::Mods { ctrl: true, ..rune::Mods::default() }
    };
    app.h.update(|s, tx| {
        let pane_id = s.terminal.active_pane_id.unwrap();
        s.terminal_click_cell(pane_id, 5, 0, link_mods, tx);
        s.terminal_click_cell(pane_id, 27, 0, link_mods, tx);
        // Clicking disallowed javascript: URI does nothing.
        s.terminal_click_cell(pane_id, 40, 0, link_mods, tx);
        // A path outside the workspace never reaches the system opener (it could launch a program).
        s.terminal_click_cell(pane_id, 62, 0, link_mods, tx);
    });
    app.pump();
    // Only the web link leaves the app; the workspace file opens in the Files panel, as TS.
    let opened = app.opener.requests();
    assert_eq!(opened, vec![OpenRequest::Url("https://example.com/docs".to_owned())]);
    app.wait_until("the file in Files", |a| a.state().environment_ui.open_file.as_deref() == Some("notes.txt"));
    assert!(app.h.by_key(aiden_desktop::environment_ui::FILE_EDITOR_KEY).is_some(), "the Files editor shows it");
}

#[test]
fn terminal_find_marks_resize_handle_persistence_and_history_replay_work_end_to_end() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Terminal find resize"));
    let workspace_id = app.h.state().workspaces.iter().find(|w| !w.no_workspace).expect("workspace").id.clone();
    let user_data = app.paths().user_data.clone();
    app.finish_lm_studio_onboarding();

    // Seed saved history with a device query that must be stripped on replay.
    let hist = history_file_path(&user_data, &workspace_id);
    std::fs::create_dir_all(hist.parent().unwrap()).unwrap();
    std::fs::write(&hist, "restored-marker-99\x1b[6n\r\n").unwrap();

    app.click_key(TERMINAL_TOGGLE_KEY);
    // New tab replays saved history immediately.
    assert!(terminal_output_text(&app).contains("restored-marker-99"));

    // Find bar: Cmd+F / Ctrl+Shift+F opens find, counts matches, Next/Prev steps, Escape returns focus.
    app.h.update(|s, _| {
        if let Some(pane) = s.terminal.panes.first_mut() {
            pane.with_screen_mut(|vt| {
                vt.write_bytes(b"\x1b]133;A\x07$ needle one\r\nneedle two\r\n\x1b]133;D;0\x07needle three\r\n", 0);
            });
        }
    });
    app.pump();
    app.h.focus(TERMINAL_INPUT_KEY);
    app.press(if cfg!(target_os = "macos") { "cmd+f" } else { "ctrl+shift+f" });
    assert!(app.h.by_key(TERMINAL_FIND_BAR_KEY).is_some());
    assert_eq!(app.h.focused().as_deref(), Some(TERMINAL_FIND_INPUT_KEY));

    app.type_text("needle");
    app.pump();
    assert_eq!(app.h.by_key(TERMINAL_FIND_COUNT_KEY).and_then(|n| n.info.text.clone()).as_deref(), Some("1 of 3"));
    app.click_key(TERMINAL_FIND_NEXT_KEY);
    assert_eq!(app.h.by_key(TERMINAL_FIND_COUNT_KEY).and_then(|n| n.info.text.clone()).as_deref(), Some("2 of 3"));
    app.click_key(TERMINAL_FIND_PREV_KEY);
    assert_eq!(app.h.by_key(TERMINAL_FIND_COUNT_KEY).and_then(|n| n.info.text.clone()).as_deref(), Some("1 of 3"));
    app.h.focus(TERMINAL_FIND_INPUT_KEY);
    app.press("Escape");
    assert!(app.h.by_key(TERMINAL_FIND_BAR_KEY).is_none());
    assert_eq!(app.h.focused().as_deref(), Some(TERMINAL_INPUT_KEY));

    // Resize handle: keyboard ArrowUp grows height and persists under aiden-agent.terminal-height-v2.
    assert!(app.h.by_key(TERMINAL_RESIZE_HANDLE_KEY).is_some());
    app.h.focus(TERMINAL_RESIZE_HANDLE_KEY);
    app.press("Up");
    let expected = DEFAULT_DRAWER_HEIGHT + 16.0;
    assert_eq!(app.h.state().terminal.height, expected);
    let saved = aiden_desktop::ui_state::load_from(&user_data);
    assert_eq!(saved.get(TERMINAL_HEIGHT_STORAGE_KEY).and_then(aiden_json::Value::as_str), Some("248"));
    app.press("Home");
    assert_eq!(app.h.state().terminal.height, MIN_DRAWER_HEIGHT);

    // Opening a second tab also replays persisted history.
    app.click_key(TERMINAL_NEW_TAB_KEY);
    assert!(terminal_output_text(&app).contains("restored-marker-99"));

    // The history log and the drawer height stay on the desktop write allowlist (plan 4.7).
    let paths = app.paths().clone();
    crate::desktop_flows::assert_profile_within_allowlist(&paths, &[]);
}

/// rust-only (main #1159 `foregroundTimer pauses when no owner window is active`): nobody reads a
/// background window's tabs, so they catch up as it becomes the active one.
#[test]
fn a_program_shows_in_its_tab_once_the_window_is_the_active_one() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("the shell's prompt", shell_waits_for_input);
    let program = |app: &AppHarness| app.state().terminal.panes[0].foreground_command();
    app.h.rt.window_focus(false);
    app.pump();
    // Typing is worth one reading, also in the background, so the program starts only after that one.
    let go = app.workspace_dir().join("go");
    app.type_text(&format!("while [ ! -e '{}' ]; do :; done; sleep 60", go.display()));
    app.press("Enter");
    let three_readings = 3 * aiden_terminal::FOREGROUND_POLL_MS + 500;
    assert!(!app.try_wait_until(three_readings, &|app| program(app).is_some()), "only the shell runs");
    std::fs::write(&go, "").expect("start the program");
    assert!(!app.try_wait_until(three_readings, &|app| program(app).is_some()), "the tab is not read");
    app.h.rt.window_focus(true);
    app.wait_until("the tab's program", |app| program(app).as_deref() == Some("sleep"));
}
