//! port-of: renderer/main/bots/bot-browser-tab.test.tsx
//!
//! A page the Bot opens to show brings its Browser view forward in its own chat.

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_core::Platform;
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_json::Object;

use super::{create_bot, is_open, launch_with, open_chat};

/// An engine whose pages are all blank.
struct BlankPages;

type EngineResult<T> = Result<T, BrowserEngineError>;

fn blank() -> EngineResult<EnginePageInfo> {
    Ok(EnginePageInfo {
        url: "about:blank".to_owned(),
        title: String::new(),
        can_go_back: false,
        can_go_forward: false,
    })
}

impl BrowserEngine for BlankPages {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(&self, _: UserAction, _: &str, _: &str, _: &str, _: Option<&str>) -> EngineResult<EnginePageInfo> {
        blank()
    }
    fn navigate(&self, _: &str, _: &str) -> EngineResult<EnginePageInfo> {
        blank()
    }
    fn reload(&self, _: &str, _: bool) -> EngineResult<EnginePageInfo> {
        blank()
    }
    fn go_back(&self, _: &str) -> EngineResult<EnginePageInfo> {
        blank()
    }
    fn go_forward(&self, _: &str) -> EngineResult<EnginePageInfo> {
        blank()
    }
    fn close_page(&self, _: &str) -> EngineResult<()> {
        Ok(())
    }
    fn snapshot(&self, _: &str, tab: &BrowserTab, _: bool) -> EngineResult<BrowserSnapshot> {
        Ok(BrowserSnapshot {
            tab: tab.clone(),
            text: String::new(),
            elements: Vec::new(),
            image: None,
            image_note: None,
            diagnostics: Vec::new(),
            accessibility_tree: None,
            console_entries: None,
            network_entries: None,
            action_timeline: None,
        })
    }
    fn interact(&self, _: &str, _: &str, _: serde_json::Value) -> EngineResult<serde_json::Value> {
        Ok(serde_json::json!({}))
    }
}

/// Planner's chat over [`BlankPages`]. Which browser is whose is one list for the whole process, so each
/// test gives Planner an id that no other test's app uses or deletes.
fn planner(bot_id: &str) -> AppHarness {
    let mut app = launch_with(Platform::MacOs, bot_id);
    app.h.update(|s, _| s.services.browser.set_engine_for_tests(Arc::new(BlankPages)));
    open_chat(&mut app);
    app
}

/// Planner's own browser tool opens a page, to show it or not.
fn open_a_page(app: &mut AppHarness, prompt: &str, show: bool) {
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    let done = format!("Done with: {prompt}");
    let mut open = Object::new();
    open.insert("open", show.into());
    open.insert("reuseExistingTab", false.into());
    let calls = vec![
        ScriptedCall { name: "browser".to_owned(), arguments: Object::new() },
        ScriptedCall { name: "browser_open".to_owned(), arguments: open },
    ];
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: done })
        .expect("scripted reply");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("the page", |_| scenario.state().results.len() == 2);
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    assert!(format!("{:?}", played.results[1].1).contains("tabId"), "no page opened: {played:?}");
}

/// ts: a tab the Bot opens to show reveals its Browser tab without taking focus from the person
#[test]
fn a_tab_the_bot_opens_to_show_reveals_its_browser_tab_without_taking_focus_from_the_person() {
    let mut app = planner("bot-planner-shows");
    open_a_page(&mut app, "Look something up quietly.", false);
    app.wait_until("the reply", |a| a.has_text("Done with: Look something up quietly."));
    app.pump();
    assert!(!is_open(&app), "a page it keeps to itself opens nothing");

    open_a_page(&mut app, "Show me the page.", true);
    app.wait_until("the Browser view", |a| is_open(a) && a.state().bots_ui.panel_tab == "browser");
    app.wait_until("the reply", |a| a.has_text("Done with: Show me the page."));
    assert!(app.role("region", "Browser").is_some());
    assert_eq!(app.h.focused().as_deref(), Some("bcp-composer"), "the keyboard stays with the person");
}

/// rust-only: a page is shown in the chat of the Bot that opened it (`bot-browser-tab.tsx:89-91`).
#[test]
fn a_page_another_bot_shows_leaves_the_open_chat_alone() {
    const PLANNER: &str = "bot-planner-elsewhere";
    let mut app = planner(PLANNER);
    create_bot(&app, "bot-reader", "Reader");
    open_a_page(&mut app, "Show me the page.", true);
    app.wait_until("the Browser view", is_open);
    app.click_button("Close Bot panel");
    app.click_starting("button", "Reader");
    app.wait_until("Reader's chat", |a| a.role("textbox", "Message Reader").is_some());

    // Planner, still at work, shows another page.
    let browser = &app.state().services.browser;
    let planners = aiden_browser::bot_workspaces::browser_workspaces_of_bot(PLANNER).pop().expect("Planner's browser");
    let page = browser.create_tab(UserAction::explicit(), &planners, None, None, None, true).expect("another page");
    let shown = page.tab_id.expect("its tab");
    assert!(browser.get_state(&planners).tabs.iter().any(|tab| tab.id == shown));
    for _ in 0..5 {
        app.pump();
    }
    assert!(!is_open(&app), "nothing of Planner's opens in Reader's chat");
    assert!(app.state().bots_ui.browser_tab.tabs.is_empty());
}
