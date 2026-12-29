//! port-of: tests/e2e/bot-handoff-own-screen.spec.ts
//!
//! End-to-end test for a Bot handoff targeting the Bot's own browser (`where: "browser"`):
//! the real Bot turn invokes `hand_off`, `BotHandoffs` -> `SessionBotLiveProjection` ->
//! `BotLiveFeed` renders the "Grocer needs you" card in `/bots/<id>` (zero raw snapshot or live
//! event injection), "Take control of Grocer’s browser" opens `https://shop.example/checkout` in
//! Grocer's own browser (via `bots:openHandoff` -> `browser_handoff_opener` -> `BrowserService`,
//! never the person's external opener), and clicking "I’m done" answers the real waiting handoff
//! and lets Grocer finish its turn.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::Value as AidenValue;
use serde_json::{Value, json};

#[derive(Clone)]
struct EnginePage {
    workspace_id: String,
    profile_id: String,
    url: String,
    title: String,
}

#[derive(Default)]
struct FixtureBrowserEngine {
    pages: Mutex<HashMap<String, EnginePage>>,
    opened: Mutex<Vec<(String, String, String)>>,
}

impl FixtureBrowserEngine {
    fn opened_pages(&self) -> Vec<(String, String, String)> {
        self.opened.lock().unwrap().clone()
    }

    fn visit(&self, workspace_id: &str, tab_id: &str, profile_id: &str, url: &str) -> EnginePageInfo {
        let title = "Shop Checkout".to_owned();
        self.pages.lock().unwrap().insert(
            tab_id.to_owned(),
            EnginePage {
                workspace_id: workspace_id.to_owned(),
                profile_id: profile_id.to_owned(),
                url: url.to_owned(),
                title: title.clone(),
            },
        );
        self.opened.lock().unwrap().push((workspace_id.to_owned(), profile_id.to_owned(), url.to_owned()));
        EnginePageInfo { url: url.to_owned(), title, can_go_back: false, can_go_forward: false }
    }

    fn page_info(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let pages = self.pages.lock().unwrap();
        let page =
            pages.get(tab_id).ok_or_else(|| BrowserEngineError::CommandFailed(format!("unknown tab {tab_id}")))?;
        Ok(EnginePageInfo {
            url: page.url.clone(),
            title: page.title.clone(),
            can_go_back: false,
            can_go_forward: false,
        })
    }
}

impl BrowserEngine for FixtureBrowserEngine {
    fn is_running(&self) -> bool {
        true
    }

    fn create_page(
        &self,
        _action: UserAction,
        workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(self.visit(workspace_id, tab_id, profile_id, url.unwrap_or("about:blank")))
    }

    fn navigate(&self, tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let (workspace_id, profile_id) = self
            .pages
            .lock()
            .unwrap()
            .get(tab_id)
            .map(|p| (p.workspace_id.clone(), p.profile_id.clone()))
            .ok_or_else(|| BrowserEngineError::CommandFailed(format!("unknown tab {tab_id}")))?;
        Ok(self.visit(&workspace_id, tab_id, &profile_id, url))
    }

    fn reload(&self, tab_id: &str, _ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        self.page_info(tab_id)
    }

    fn go_back(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        self.page_info(tab_id)
    }

    fn go_forward(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        self.page_info(tab_id)
    }

    fn close_page(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        self.pages.lock().unwrap().remove(tab_id);
        Ok(())
    }

    fn snapshot(
        &self,
        _tab_id: &str,
        tab: &BrowserTab,
        _include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        Ok(BrowserSnapshot {
            tab: tab.clone(),
            text: "Choose delivery slot".to_owned(),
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

    fn interact(&self, _tab_id: &str, action: &str, params: Value) -> Result<Value, BrowserEngineError> {
        if action == "cdp" && params.get("method").and_then(Value::as_str) == Some("DOM.getDocument") {
            return Ok(json!({ "root": { "backendNodeId": 1, "nodeType": 9, "nodeName": "#document" } }));
        }
        Ok(json!({ "value": null }))
    }

    fn clear_profile_data(&self, profile_id: &str) -> Result<(), BrowserEngineError> {
        self.pages.lock().unwrap().retain(|_, page| page.profile_id != profile_id);
        Ok(())
    }
}

/// ts: a step on the Bot's own browser opens in the Bot's browser, not the person's, and is answered Done
#[test]
fn a_step_on_the_bots_own_browser_opens_in_the_bots_browser_not_the_persons_and_is_answered_done() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();

    // Attach an in-process BrowserEngine so Grocer's Bot browser runs real tabs/holds without Chrome.
    let engine = Arc::new(FixtureBrowserEngine::default());
    let engine_ref = Arc::clone(&engine);
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine_ref));

    let bot_id = "bot-shop";
    app.wait_until("Bot capability store initialized", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access notice");
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(bot_id.to_owned()),
            bot: BotCreateInput::new("Grocer", "Orders the weekly shop").description("Orders the weekly shop"),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .expect("create Grocer");

    // Script Grocer's turn to call the real `hand_off` tool targeting its own browser.
    let AidenValue::Object(arguments) = aiden_json::json!({
        "action": "Choose the delivery slot on the checkout page",
        "why": "The shop wants you to pick the time yourself.",
        "open": { "url": "https://shop.example/checkout" },
        "where": "browser",
    }) else {
        unreachable!("object literal")
    };
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Order this week's groceries".to_owned(),
            calls: vec![ScriptedCall { name: "hand_off".to_owned(), arguments }],
            final_text: "Delivery slot confirmed.".to_owned(),
        })
        .expect("script hand_off turn");

    // Open Grocer through the real Bots sidebar and wait for the real live feed snapshot.
    app.click_role("button", "Bots");
    app.wait_until("Grocer listed under Bots", |a| a.button("Grocer").is_some());
    app.click_button("Grocer");
    app.wait_until("Grocer chat pane ready from live feed", |a| {
        a.state().bots_ui.chat_pane.snapshot().is_some() && a.role("textbox", "Message Grocer").is_some()
    });

    // Send the real user message; Grocer calls `hand_off` and the real live projection shows the card.
    app.fill("bcp-composer", "Order this week's groceries");
    app.press("Enter");
    app.wait_until("Grocer needs you card visible from real hand_off tool", |a| {
        a.role("group", "Grocer needs you").is_some()
    });

    assert!(app.has_text("Needs you: Choose the delivery slot on the checkout page"));
    assert!(
        app.has_text_containing("Opens in Grocer’s own browser at shop.example, not in yours."),
        "card explains the step opens in Grocer's own browser"
    );
    assert!(app.button("Open shop.example").is_none(), "never offers an external browser button");
    assert!(app.button("Take control of Grocer’s browser").is_some());
    assert!(app.opener.requests().is_empty(), "external opener is unused");

    let pending = app.state().services.bots.runtime.handoffs.pending(Some(bot_id));
    assert_eq!(pending.len(), 1, "one real pending handoff registered in BotHandoffs");
    assert!(!pending[0].wait_id.is_empty(), "real pending handoff has a wait_id");

    // Click "Take control of Grocer’s browser" in the real Rune UI; `run_effects` dispatches
    // `open_handoff_async` -> `bots:openHandoff` -> `DesktopBotHandoffOpenPort` ->
    // `browser_handoff_opener` -> `AidenBrowserBotService`, opening the tab in Grocer's own
    // browser and revealing Grocer's Browser side panel beside the chat.
    app.click_button("Take control of Grocer’s browser");
    app.wait_until("Grocer's browser tab opened and side panel revealed", |a| {
        !engine.opened_pages().is_empty()
            && a.state().bots_ui.panel_open
            && a.state().bots_ui.panel_tab == "browser"
            // The page shows as soon as it opens, which may be before the hand-off is answered.
            && a.state().bots_ui.chat_pane.panel_open
            && a.button("I’m done").is_some()
    });

    assert!(app.opener.requests().is_empty(), "person's external browser must never open");
    let opened = engine.opened_pages();
    assert!(
        opened.iter().any(|(_, _, url)| url == "https://shop.example/checkout"),
        "checkout URL opened inside Grocer's own browser: {opened:?}"
    );
    assert!(
        app.state().bots_ui.panel_open && app.state().bots_ui.chat_pane.panel_open,
        "Bot panel opens beside the chat on its browser"
    );
    assert!(app.button("I’m done").is_some(), "I’m done button visible after taking control");

    // Clicking "I’m done" routes through `run_effects(BotChatEffect::AnswerHandoff)` ->
    // `BotHandoffs::answer(..., done)`, unblocking the real `hand_off` tool so Grocer finishes.
    app.click_button("I’m done");
    app.wait_until("Grocer finishes turn after handoff answered Done", |a| {
        a.has_text_containing("Delivery slot confirmed.") && !a.state().bots_ui.chat_pane.is_running()
    });

    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    assert_eq!(played.issued_tool_names, vec!["hand_off".to_owned()]);
    assert!(app.state().services.bots.runtime.handoffs.pending(Some(bot_id)).is_empty());
    app.wait_until("the card is gone", |a| a.role("group", "Grocer needs you").is_none());
    assert!(app.opener.requests().is_empty(), "person's external browser still never opened");
}
