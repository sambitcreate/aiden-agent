//! Rust-only: where the composer sits beside the Environment panel (`workbench-panel.tsx` and
//! `environment-panel-layout.ts` are the specs; no TS e2e measures it). When the workbench is
//! wide enough the panel is pinned (`tools-pinned`): it sits beside the chat in a row and the chat
//! column, composer included, narrows to the space left of it. Below
//! `INLINE_MIN_CONTAINER_WIDTH` (1040) the panel floats (`tools-floating`, as browser.spec asserts
//! at 1280×800): an `absolute top-14 right-3 bottom-3` card over a chat that does not yield.

use aiden_e2e::{AppHarness, Options};

fn rect(app: &AppHarness, key: &str) -> [f32; 4] {
    app.h.by_key(key).unwrap_or_else(|| panic!("{key} is on screen")).info.rect
}

fn surface_mode(app: &AppHarness) -> Option<String> {
    app.h.by_key("environment-surface-mode").and_then(|n| n.info.description.clone())
}

fn settle(app: &mut AppHarness) {
    // The panel's width eases in; let the layout land.
    for _ in 0..30 {
        app.pump();
    }
}

#[test]
fn the_composer_stays_beside_a_pinned_environment_panel_and_under_a_floating_one() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("hello there");
    app.wait_for_reply("");
    app.click_key("environment-toggle");
    settle(&mut app);

    // 1280×800 with the sidebar open: 1008 px of workbench, so the panel floats over the chat
    // and the composer stays centered on the whole chat area.
    assert_eq!(surface_mode(&app).as_deref(), Some("tools-floating"));
    let chat = rect(&app, "chat-footer");
    let column = rect(&app, "chat-footer-column");
    let centre = |r: [f32; 4]| r[0] + r[2] / 2.0;
    assert!((centre(column) - centre(chat)).abs() <= 1.0, "centered on the chat: {column:?} in {chat:?}");

    // 1600×900: pinned beside the chat; the composer and its send button sit left of the panel.
    app.resize((1600.0, 900.0));
    settle(&mut app);
    assert_eq!(surface_mode(&app).as_deref(), Some("tools-pinned"));
    let panel = rect(&app, "environment-tools-surface");
    let column = rect(&app, "chat-footer-column");
    let send = app.composer_primary_button().expect("the composer's primary button").info.rect;
    assert!(column[0] + column[2] <= panel[0] + 0.5, "the composer {column:?} ends before the panel {panel:?}");
    assert!(send[0] + send[2] <= panel[0], "the send button {send:?} is left of the panel {panel:?}");
    assert!(send[0] >= column[0], "the send button is inside the composer");
}
