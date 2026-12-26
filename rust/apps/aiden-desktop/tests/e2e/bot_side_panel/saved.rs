//! port-of: renderer/main/bots/bot-panel.test.tsx
//!
//! What the panel saves for the next launch, and what it does with a save it can't use.

use aiden_core::Platform;
use aiden_e2e::{AppHarness, read_json};

use super::{ACTIVITY, LIBRARY, is_open, launch, open_chat, open_panel, planner, planner_who_wrote_groceries};

const OPEN_KEY: &str = "aiden-agent.bot-panel.open";
const TAB_KEY: &str = "aiden-agent.bot-panel.tab";
const WIDTH_KEY: &str = "aiden-agent.bot-panel.width";
const STATE_FILE: &str = "rust-ui-state.json";

fn saved(app: &AppHarness, key: &str) -> Option<String> {
    read_json(&app.paths().user_data.join(STATE_FILE)).get(key)?.as_str().map(str::to_owned)
}

/// The workspace panel's own keys and what they hold.
fn of_workspace(app: &AppHarness) -> Vec<String> {
    let state = read_json(&app.paths().user_data.join(STATE_FILE));
    let entries = state.as_object().into_iter().flatten();
    entries.filter(|(key, _)| key.starts_with("aiden-agent.environment.")).map(|(k, v)| format!("{k}={v:?}")).collect()
}

/// Planner's chat after a launch, which may have come back to it by itself.
fn back_in_the_chat(app: &mut AppHarness) {
    if app.state().bots_ui.active_bot_id.is_none() {
        open_chat(app);
    }
    app.wait_until("Planner's chat", |a| a.role("textbox", "Message Planner").is_some());
}

/// ts: a file asked for twice is two requests, and the toggle closes and reopens on the same tab
#[test]
fn a_file_asked_for_twice_is_two_requests_and_the_toggle_closes_and_reopens_on_the_same_tab() {
    let mut app = planner_who_wrote_groceries();
    for _ in 0..2 {
        app.click_button("Open groceries.md");
        app.wait_until("the file", |a| a.h.by_key("library-contents").is_some());
        app.click_button("All files");
        app.wait_until("the list", |a| a.h.by_key("library-contents").is_none());
    }
    app.click_button("Hide panel");
    assert!(!is_open(&app));
    app.click_button("Show panel");
    app.wait_until("the panel", is_open);
    assert!(app.has_state("tab", "Library", "selected"));
}

/// ts: the panel persists under its literal keys, so a relaunch finds them
#[test]
fn the_panel_persists_under_its_literal_keys_so_a_relaunch_finds_them() {
    let mut app = planner();
    open_panel(&mut app);
    app.click_key(LIBRARY);
    app.wait_until("the view on disk", |a| saved(a, TAB_KEY).as_deref() == Some("files"));
    assert_eq!(saved(&app, OPEN_KEY).as_deref(), Some("true"));
    app.click_button("Close Bot panel");
    app.wait_until("the close on disk", |a| saved(a, OPEN_KEY).as_deref() == Some("false"));
    assert_eq!(saved(&app, TAB_KEY).as_deref(), Some("files"));
}

/// ts: the Bot panel comes back open on its last tab after a relaunch, under its own keys only
#[test]
fn the_bot_panel_comes_back_open_on_its_last_tab_after_a_relaunch_under_its_own_keys_only() {
    let mut app = planner();
    let before = of_workspace(&app);
    open_panel(&mut app);
    app.click_key(LIBRARY);
    app.pump();
    assert_eq!(of_workspace(&app), before, "the workspace panel's keys are left alone");
    let mut app = app.relaunch();
    back_in_the_chat(&mut app);
    app.wait_until("the panel as it was", |a| is_open(a) && a.has_state("tab", "Library", "selected"));
}

/// ts: a saved tab this build doesn't know, or a garbled open flag, opens closed on Activity
#[test]
fn a_saved_tab_this_build_doesnt_know_or_a_garbled_open_flag_opens_closed_on_activity() {
    let mut app = planner();
    open_panel(&mut app);
    app.click_key(LIBRARY);
    app.pump();
    let mut app = app.relaunch_with(|profile| {
        let path = profile.paths.user_data.join(STATE_FILE);
        let text = std::fs::read_to_string(&path).expect("the saved state");
        let mut state: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        state[OPEN_KEY] = "yes".into();
        state[TAB_KEY] = "a view of a later build".into();
        std::fs::write(path, state.to_string()).expect("the garbled state");
    });
    back_in_the_chat(&mut app);
    assert!(!is_open(&app));
    open_panel(&mut app);
    assert!(app.has_state("tab", "Activity", "selected"));
}

/// ts: storage that throws leaves the panel closed on Activity, and it still works
#[test]
fn storage_that_throws_leaves_the_panel_closed_on_activity_and_it_still_works() {
    let mut app = planner();
    open_panel(&mut app);
    app.click_key(LIBRARY);
    app.pump();
    // A folder in the file's place can be neither read nor written.
    let mut app = app.relaunch_with(|profile| {
        let path = profile.paths.user_data.join(STATE_FILE);
        std::fs::remove_file(&path).expect("the saved state");
        std::fs::create_dir_all(path.join("in the way")).expect("a folder in its place");
    });
    back_in_the_chat(&mut app);
    assert!(!is_open(&app));
    open_panel(&mut app);
    assert!(app.has_state("tab", "Activity", "selected"));
    app.click_key(LIBRARY);
    app.wait_until("Library", |a| a.has_state("tab", "Library", "selected"));
    app.click_button("Close Bot panel");
    assert!(!is_open(&app));
}

/// ts: resizing the Bot panel saves its width under its own key and leaves the workspace width alone
#[test]
fn resizing_the_bot_panel_saves_its_width_under_its_own_key_and_leaves_the_workspace_width_alone() {
    let mut app = launch(Platform::MacOs);
    app.resize((1800.0, 900.0));
    open_chat(&mut app);
    open_panel(&mut app);
    app.pump();
    let before = of_workspace(&app);
    let width = |a: &AppHarness| a.role("complementary", "Bot panel").expect("the panel").info.rect[2];
    let narrow = width(&app);
    app.h.focus("bot-panel-resize");
    app.press("End");
    app.wait_until("the width on disk", |a| saved(a, WIDTH_KEY).is_some());
    app.h.settle();
    let wide = width(&app);
    assert!(wide > narrow, "{narrow} -> {wide}");
    assert_eq!(saved(&app, WIDTH_KEY), Some(wide.to_string()));
    assert_eq!(of_workspace(&app), before);
    let mut app = app.relaunch();
    app.resize((1800.0, 900.0));
    back_in_the_chat(&mut app);
    app.wait_until("the panel as wide as it was", |a| is_open(a) && (width(a) - wide).abs() < 1.0);
    app.click_key(ACTIVITY);
}
