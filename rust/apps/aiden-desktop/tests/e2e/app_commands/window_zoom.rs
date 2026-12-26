//! Actual Size, Zoom In and Zoom Out (the `resetZoom`, `zoomIn` and `zoomOut` roles of
//! `application-menu-core.ts:156-158`): the window's contents grow, the window does not.

use aiden_desktop::window_state;
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};

use super::*;

const SIDEBAR: &str = aiden_shell::sidebar::SIDEBAR_KEY;

/// How wide `key` is on the screen, in window points.
fn width_on_screen(app: &AppHarness, key: &str) -> f32 {
    app.h.by_key(key).unwrap_or_else(|| panic!("no {key}")).info.rect[2] * app.state().zoom_factor()
}

/// The window in the points it is laid out in.
fn room(app: &AppHarness) -> (f32, f32) {
    let (width, height) = app.state().viewport();
    (width.round(), height.round())
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.5
}

#[test]
fn the_three_keys_zoom_the_contents_and_the_window_keeps_its_size() {
    let mut app = started();
    app.resize((1_200.0, 800.0));
    let sidebar = width_on_screen(&app, SIDEBAR);
    app.h.focus(COMPOSER_INPUT_KEY);
    // Two steps are one level: 1.2 times as large.
    app.press("mod+=");
    app.press("mod+=");
    app.pump();
    assert_eq!(room(&app), (1_000.0, 667.0));
    assert!(near(width_on_screen(&app, SIDEBAR), sidebar * 1.2), "the sidebar grows with the rest");
    assert_eq!(app.state().composer.edit.text, "", "the keys type nothing");

    // The saved window is as large as it was, and the next launch is as zoomed.
    app.h.update(window_state::close);
    let path = app.paths().user_data.join("main-window-state.json");
    let saved = aiden_e2e::read_json(&path);
    let side = |name: &str| saved.get("bounds")?.get(name)?.as_f64();
    assert_eq!((side("width"), side("height")), (Some(1_200.0), Some(800.0)));
    let mut app = app.relaunch();
    app.resize((1_200.0, 800.0));
    assert_eq!(room(&app), (1_000.0, 667.0));

    app.press("mod+-");
    app.press("mod+-");
    app.press("mod+-");
    app.pump();
    assert!(near(app.state().viewport().0, 1_200.0 * 1.2_f32.sqrt()), "{:?}", app.state().viewport());
    app.press("mod+0");
    app.pump();
    assert_eq!(room(&app), (1_200.0, 800.0));
}

#[test]
fn a_window_too_narrow_for_the_sidebar_when_zoomed_folds_it() {
    let mut app = started();
    app.resize((1_000.0, 700.0));
    let wide = app.state().environment_container_width();
    for _ in 0..6 {
        app.press("mod+=");
    }
    app.pump();
    // 1.2^3: the layout has 579 of its points where it had 1000.
    assert!(near(app.state().viewport().0, 1_000.0 / 1.728));
    assert!(app.state().environment_container_width() < wide);
    // The width limits count the points of the layout, as media queries do.
    let content = app.h.by_key("conversation").expect("the chat").info.rect;
    assert!(content[0] + content[2] <= app.state().viewport().0 + 1.0, "{content:?}");
}

#[test]
fn a_page_in_the_window_keeps_its_own_size() {
    let mut app = started();
    app.press("mod+=");
    app.press("mod+=");
    app.pump();
    app.h.update(|s, tx| {
        let resize = BrowserPanelCommand::Resize { tab_id: "page".to_owned(), width: 500.0, height: 400.0, scale: 2.0 };
        s.on_browser_command(resize, tx);
    });
    // 500 points of the layout are 600 on the screen, which the page gets as its own.
    assert_eq!(app.state().browser.last_sizes.get("page"), Some(&(600.0, 480.0, 2.0)));
}

#[test]
fn an_open_diagram_takes_the_keys_for_itself() {
    let mut app = started();
    let reply = app.provider.enqueue_streamed_reply("Draw it").expect("queue the diagram");
    app.send("Draw it");
    reply.push("```mermaid\nflowchart LR\n  A[Client] --> B[Server]\n```");
    reply.finish(false);
    app.wait_until("the diagram", |a| a.role("button", "Expand diagram").is_some());
    app.click_role("button", "Expand diagram");
    app.wait_until("its preview", |a| a.role("dialog", "Flowchart preview").is_some());
    app.press("mod+=");
    assert!(app.state().transcript_ui.mermaid_zoom.0.owns_escape(), "the diagram grew");
    assert!(near(app.state().zoom_factor(), 1.0), "the window did not");
    app.press("Escape");
    app.press("Escape");
    app.wait_until("the preview closes", |a| a.role("dialog", "Flowchart preview").is_none());
    app.press("mod+=");
    assert!(app.state().zoom_factor() > 1.05, "the window takes them again");
}
