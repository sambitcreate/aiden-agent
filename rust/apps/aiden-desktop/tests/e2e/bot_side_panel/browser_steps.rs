//! Rust-only: a Bot's page that goes back or opens another one shows it without the person doing
//! anything more. Main publishes `did-navigate` for every workspace (`main/services/browser/service.ts`
//! 1055-1090); here the window has to look, because the engine's process cannot wake it.

use aiden_browser::bot_workspaces::bot_id_for_browser_workspace;
use aiden_browser::engine::UserAction;
use aiden_browser::types::BrowserTab;
use aiden_core::Platform;
use aiden_e2e::AppHarness;

use super::{launch_with, open_chat, open_panel};
use crate::browser_window_free::Held;

/// Planner's Browser view on a page that has loaded, which the panel shows.
fn planner(bot_id: &str) -> (AppHarness, Held) {
    let mut app = launch_with(Platform::MacOs, bot_id);
    let engine = Held::install(&mut app);
    engine.let_go("create");
    open_chat(&mut app);
    // Opening the panel asks which browser is Planner's.
    open_panel(&mut app);
    let workspace_of = |a: &AppHarness| a.state().bots_ui.browser_tab.workspace_id.clone();
    app.wait_until("Planner's browser", |a| bot_id_for_browser_workspace(&workspace_of(a)).is_some());
    let workspace = workspace_of(&app);
    let address = Some("http://127.0.0.1:9/slow");
    let browser = &app.state().services.browser;
    browser.open_tab(UserAction::explicit(), &workspace, address, None, None, true).expect("a page");
    app.wait_until("Planner's browser in Activity", |a| a.button("Planner’s browser").is_some());
    app.click_button("Planner’s browser");
    app.wait_until("the page", |a| shows(a, "Slow page"));
    (app, engine)
}

fn shows(app: &AppHarness, title: &str) -> bool {
    let page = pages(app).pop();
    app.state().bots_ui.panel_tab == "browser" && page.is_some_and(|tab| tab.title == title && !tab.loading)
}

/// The pages of the Bot's browser in its panel.
fn pages(app: &AppHarness) -> Vec<BrowserTab> {
    app.state().browser.strip_state.as_ref().map(|state| state.tabs.clone()).unwrap_or_default()
}

/// Every look at the browser asks for the next one, so no input is needed for what the page does.
#[track_caller]
fn looks_again_by_itself(app: &mut AppHarness) {
    let mut asked = String::new();
    app.h.update(|s, tx| {
        s.browser_live_tick(tx);
        asked = format!("{tx:?}");
    });
    let wakes = asked.split_once("wakes: [").and_then(|(_, rest)| rest.split_once(']')).expect("the wakes asked for").0;
    assert!(wakes.contains("33ms"), "the wakes asked for: {wakes:?}");
}

#[test]
fn back_in_a_bots_browser_shows_the_page_it_went_to() {
    let (mut app, engine) = planner("bot-planner-goes-back");
    app.click_key("browser-back-btn");
    app.wait_until("the engine to hold the step", |_| engine.holds("back"));
    looks_again_by_itself(&mut app);
    engine.let_go("back");
    app.wait_until("the page before", |a| shows(a, "Page before"));
    let page = pages(&app).remove(0);
    assert_eq!(page.url, "http://127.0.0.1:9/before");
    assert!(page.can_go_back && !page.can_go_forward);
}

#[test]
fn a_page_a_bots_page_opens_finishes_loading() {
    let (mut app, _engine) = planner("bot-planner-opens");
    app.click_key("browser-reload-btn");
    app.wait_until("the page it opened", |a| shows(a, "Opened page"));
    assert_eq!(pages(&app).len(), 2);
}

#[test]
fn a_bots_page_shows_in_its_panel_and_the_chat_keeps_its_own_browser() {
    let (mut app, _engine) = planner("bot-planner-shows");
    crate::bot_side_panel::look::snap(&mut app, "browser-tab");
    // The header is still getting lower when the page comes; the browser then grows with the view.
    app.h.settle();
    let rect = |key: &str| app.h.by_key(key).unwrap_or_else(|| panic!("nothing is keyed {key}")).info.rect;
    assert_eq!(rect("browser-panel"), rect("bot-panel-body"), "the browser fills the view");
    // Its own address bar and tabs, and none of the person's: `bot-browser-tab.test.tsx:124-190`.
    let address = app.role("textbox", "Search or enter URL").expect("the address");
    assert_eq!(address.info.text.as_deref(), Some("http://127.0.0.1:9/slow"));
    assert!(app.role("tab", "Slow page").is_some() && app.button("New browser tab").is_some());
    assert!(app.button("Choose browser profile").is_none() && app.button("Annotate").is_none());
    let workspace = pages(&app).remove(0).workspace_id;
    assert_eq!(app.state().active_browser_workspace_id(), workspace);
    let visible = |a: &AppHarness| a.state().services.browser.get_state(&workspace).tabs[0].visible;
    assert_eq!(visible(&app), Some(true));

    // A new tab stays in the Bot's panel; the chat's side panel is left alone.
    let tools = app.state().environment_ui.tools_open;
    app.click_button("New browser tab");
    app.wait_until("another tab", |a| pages(a).len() == 2);
    assert_eq!(app.state().environment_ui.tools_open, tools);
    assert_eq!(app.state().bots_ui.panel_tab, "browser");

    // Leaving the view hides its pages and gives the browser back to the chat.
    app.click_key("bot-panel-back");
    app.wait_until("the chat's own browser", |a| a.state().active_browser_workspace_id() != workspace);
    assert!(app.state().browser.strip_state.is_none(), "the person has no page of their own");
    assert_eq!(visible(&app), Some(false));
}
