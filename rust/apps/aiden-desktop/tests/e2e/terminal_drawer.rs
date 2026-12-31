//! port-of: renderer/components/terminal-drawer.test.tsx
//!
//! The TS cases read the drawer's and the Ghostty surface's sources. Rune draws the terminal
//! itself, so each case checks the same contract on the running drawer: the grid follows the
//! screen element's own box, and the workspace terminal is the libghostty-vt screen (a labelled
//! log that takes focus, opens links only on an explicit click through the link opener, and clears
//! its screen and scrollback). The wasm, Vite, CSP and package.json lines have no counterpart.

use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_core::OpenRequest;
use aiden_desktop::terminal::{
    TERMINAL_CLEAR_KEY, TERMINAL_DRAWER_KEY, TERMINAL_INPUT_KEY, TERMINAL_RESIZE_HANDLE_KEY, TERMINAL_SPLIT_H_KEY,
    TERMINAL_TOGGLE_KEY, TerminalHost,
};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_terminal::{DEFAULT_CELL_H, DEFAULT_CELL_W};

fn open_terminal() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("the shell to wait for input", |a| {
        a.state().terminal.panes.first().is_some_and(|pane| pane.with_screen(|vt| vt.is_bracketed_paste()))
    });
    app
}

/// Every pane's `(cols, rows)` is the whole cells that fit its own screen element.
fn grids_fit_their_boxes(app: &AppHarness) -> bool {
    app.state().terminal.panes.iter().all(|pane| {
        let Some(screen) = app.h.by_key(&format!("terminal-screen-{}", pane.id)) else { return false };
        let [_, _, width, height] = screen.info.rect;
        let cols = ((width / DEFAULT_CELL_W).floor() as u16).clamp(20, 500);
        let rows = ((height / DEFAULT_CELL_H).floor() as u16).clamp(4, 300);
        pane.with_screen(|vt| (vt.cols(), vt.rows())) == (cols, rows)
    })
}

fn pane_size(app: &AppHarness) -> (u16, u16) {
    let pane = app.state().terminal.panes.first().expect("a terminal pane");
    pane.with_screen(|vt| (vt.cols(), vt.rows()))
}

/// ts: the Ghostty surface sizes its backing store from the canvas box
#[test]
fn the_ghostty_surface_sizes_its_backing_store_from_the_canvas_box() {
    let mut app = open_terminal();
    app.wait_until("the grid fits its screen", grids_fit_their_boxes);
    let opened = pane_size(&app);

    // The window narrows: the grid follows the screen's box, not the drawer's or the window's.
    app.resize((760.0, 800.0));
    app.wait_until("the narrower grid", |a| pane_size(a).0 < opened.0 && grids_fit_their_boxes(a));

    // A taller drawer gives more rows.
    let before = pane_size(&app);
    app.h.focus(TERMINAL_RESIZE_HANDLE_KEY);
    for _ in 0..4 {
        app.press("ArrowUp");
    }
    app.wait_until("the taller grid", |a| pane_size(a).1 > before.1 && grids_fit_their_boxes(a));

    // Split panes each measure their own half.
    app.resize((1400.0, 900.0));
    app.wait_until("the wide grid", |a| pane_size(a).0 > before.0 && grids_fit_their_boxes(a));
    let whole = pane_size(&app);
    app.click_key(TERMINAL_SPLIT_H_KEY);
    app.wait_until("two grids, each fitting its half", |a| {
        a.state().terminal.panes.len() == 2 && pane_size(a).0 < whole.0 && grids_fit_their_boxes(a)
    });
}

/// ts: the workspace terminal hosts libghostty-vt instead of xterm.js
#[test]
fn the_workspace_terminal_hosts_libghostty_vt_instead_of_xterm_js() {
    let mut app = open_terminal();
    assert!(app.h.by_key(TERMINAL_DRAWER_KEY).is_some());
    assert!(app.role("log", "Terminal output").is_some(), "the screen is a labelled log");
    // `if (activeRef.current) next.focus()`.
    assert_eq!(app.h.focused().as_deref(), Some(TERMINAL_INPUT_KEY));

    let pane_id = app.state().terminal.active_pane_id.expect("active pane");
    let show = |app: &mut AppHarness| {
        app.with_app(|s| {
            s.terminal.panes[0].with_screen_mut(|vt| {
                vt.clear_view();
                vt.write_bytes(b"https://example.com/docs ftp://example.com/x", 0);
            });
        });
        app.pump();
    };
    show(&mut app);
    let held = if cfg!(target_os = "macos") {
        rune::Mods { cmd: true, ..rune::Mods::default() }
    } else {
        rune::Mods { ctrl: true, ..rune::Mods::default() }
    };

    // A plain click, and a link the opener can't open, do nothing.
    app.h.update(|s, tx| {
        s.terminal_click_cell(pane_id, 5, 0, rune::Mods::default(), tx);
        s.terminal_click_cell(pane_id, 30, 0, held, tx);
    });
    app.pump();
    assert!(app.opener.requests().is_empty());

    // The held key flips the saved link choice, as it does everywhere in the app: from "ask" to
    // the system browser, and from "system browser" to Aiden's own.
    app.h.update(|s, tx| s.terminal_click_cell(pane_id, 5, 0, held, tx));
    app.pump();
    assert_eq!(app.opener.requests(), vec![OpenRequest::Url("https://example.com/docs".to_owned())]);
    let workspace_id = app.state().workspaces.iter().find(|w| !w.no_workspace).expect("workspace").id.clone();
    app.with_app(|s| {
        s.services.browser.set_engine_for_tests(std::sync::Arc::new(crate::browser_floating::OfflineEngine));
        s.set_link_opening_preference(BrowserLinkOpening::External).expect("saved");
    });
    app.h.update(|s, tx| s.terminal_click_cell(pane_id, 5, 0, held, tx));
    app.pump();
    assert_eq!(app.opener.requests().len(), 1, "the saved choice keeps the link out of the system browser");
    let tabs = app.state().services.browser.get_state(&workspace_id);
    assert!(format!("{tabs:?}").contains("https://example.com/docs"), "Aiden's browser has the page: {tabs:?}");

    // Aiden's browser came up in the Environment, which floats over the chat here and not over the
    // terminal under it (chat-layout.tsx, environment-panel.tsx).
    let panel = app.role("complementary", "Environment work surface").expect("the Environment").info.rect;
    let drawer = app.h.by_key(TERMINAL_DRAWER_KEY).expect("the drawer").info.rect;
    assert!(panel[1] + panel[3] <= drawer[1], "{panel:?} ends above {drawer:?}");

    // Clear empties the screen and its scrollback (`CSI 3J CSI 2J CSI H`).
    app.with_app(|s| {
        s.terminal.panes[0].with_screen_mut(|vt| {
            for line in 0..400 {
                vt.write_bytes(format!("scrollback {line}\r\n").as_bytes(), 0);
            }
        });
    });
    app.pump();
    assert!(app.state().terminal.panes[0].with_screen(|vt| vt.scrollback_len()) > 0);
    app.click_key(TERMINAL_CLEAR_KEY);
    app.wait_until("an empty screen and scrollback", |a| {
        a.state().terminal.panes[0].with_screen(|vt| {
            vt.scrollback_len() == 0 && !vt.visible_rows().iter().any(|row| row.text().contains("scrollback"))
        })
    });
}
