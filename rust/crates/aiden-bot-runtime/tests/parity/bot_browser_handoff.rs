//! port-of: main/services/bot-runtime/bot-browser-handoff.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_browser_handoff::{
    BotBrowserHandoffDeps, BotBrowserHandoffOpener, create_bot_browser_handoff_opener,
};
use aiden_bot_runtime::bot_browser_types::{BotBrowserCommandContext, BotBrowserOwner, BotBrowserService};
use aiden_bot_runtime::bot_handoffs::{BotHandoffRequest, BotHandoffs};
use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl};
use aiden_bot_runtime::error::BotResult;
use aiden_browser::policies::BrowserApprovalTarget;
use aiden_browser::tools::BrowserToolCommandResult;
use aiden_browser::types::{BrowserAgentAccessOverride, BrowserDefaults, BrowserHoldReason, BrowserState};
use serde_json::{Value, json};

const BOT: &str = "bot:ada";
const WORKSPACE: &str = "bot-home-ada";

#[derive(Clone)]
struct FakeTab {
    url: String,
    document_revision: String,
    hold: Option<(String, BrowserHoldReason)>,
}

struct FakeShared {
    tabs: Vec<(String, FakeTab)>,
    created: Vec<(Value, String)>,
    opened: u32,
    shown_in: Option<BotBrowserOwner>,
    on_command: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct FakeBrowser {
    shared: Mutex<FakeShared>,
}

impl FakeBrowser {
    fn new(owner: Option<BotBrowserOwner>) -> Arc<Self> {
        Arc::new(Self {
            shared: Mutex::new(FakeShared {
                tabs: Vec::new(),
                created: Vec::new(),
                opened: 0,
                shown_in: owner,
                on_command: None,
            }),
        })
    }

    fn tabs(&self) -> Vec<(String, FakeTab)> {
        self.shared.lock().unwrap().tabs.clone()
    }

    fn created(&self) -> Vec<(Value, String)> {
        self.shared.lock().unwrap().created.clone()
    }

    fn add_tab(&self, id: &str, url: &str) {
        self.shared
            .lock()
            .unwrap()
            .tabs
            .push((id.to_owned(), FakeTab { url: url.to_owned(), document_revision: "1".to_owned(), hold: None }));
    }

    fn delete_tab(&self, id: &str) {
        self.shared.lock().unwrap().tabs.retain(|(tab_id, _)| tab_id != id);
    }

    fn set_tab_revision(&self, id: &str, revision: &str) {
        if let Some((_, tab)) = self.shared.lock().unwrap().tabs.iter_mut().find(|(tab_id, _)| tab_id == id) {
            tab.document_revision = revision.to_owned();
        }
    }

    fn held_by(&self, tab_id: &str) -> Option<(String, BrowserHoldReason)> {
        self.shared.lock().unwrap().tabs.iter().find(|(id, _)| id == tab_id).and_then(|(_, tab)| tab.hold.clone())
    }

    fn shown_in(&self) -> Option<u64> {
        self.shared.lock().unwrap().shown_in.as_ref().map(|owner| owner.id)
    }

    fn set_on_command(&self, callback: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.shared.lock().unwrap().on_command = callback;
    }

    fn state(active: Option<String>) -> BrowserState {
        BrowserState {
            workspace_id: WORKSPACE.to_owned(),
            revision: 0,
            tabs: Vec::new(),
            active_tab_id: active,
            selected_tab_id_by_chat: None,
            profiles: Vec::new(),
            defaults: BrowserDefaults::default(),
            agent_access_override: BrowserAgentAccessOverride::Inherit,
            agent_access_allowed: true,
            history: Vec::new(),
            servers: Vec::new(),
        }
    }
}

#[async_trait::async_trait]
impl BotBrowserService for FakeBrowser {
    fn get_bot_state(&self, workspace_id: &str) -> aiden_browser::types::BrowserState {
        self.get_state(workspace_id)
    }
    async fn probe_agent_target(
        &self,
        _: &str,
        _: &str,
        _: aiden_bot_runtime::bot_browser_types::BrowserProbeTarget,
    ) -> Result<Option<aiden_bot_runtime::bot_browser_types::BrowserFieldProbe>, String> {
        unreachable!("no element is probed here")
    }
    fn close_bot_tabs(&self, _: &str) {
        unreachable!("no Bot is deleted here")
    }
    fn get_state(&self, _workspace_id: &str) -> BrowserState {
        let shared = self.shared.lock().unwrap();
        FakeBrowser::state(shared.tabs.last().map(|(id, _)| id.clone()))
    }

    async fn command(
        &self,
        workspace_id: &str,
        command: Value,
        context: BotBrowserCommandContext,
    ) -> Result<BrowserToolCommandResult, String> {
        assert_eq!(workspace_id, WORKSPACE);
        let callback = self.shared.lock().unwrap().on_command.clone();
        if let Some(callback) = callback {
            callback();
        }
        self.shared.lock().unwrap().created.push((command.clone(), context.source.clone()));
        let action = command.get("action").and_then(Value::as_str).unwrap_or("");
        if action == "select" {
            let tab_id = command.get("tabId").and_then(Value::as_str).unwrap_or("").to_owned();
            if !self.shared.lock().unwrap().tabs.iter().any(|(id, _)| *id == tab_id) {
                return Err("This browser tab is no longer available.".to_owned());
            }
            return Ok(BrowserToolCommandResult {
                state: self.get_state(workspace_id),
                tab_id: Some(tab_id),
                value: None,
                snapshot: None,
                recording: None,
            });
        }
        let url = command.get("url").and_then(Value::as_str).unwrap_or("about:blank").to_owned();
        if action == "open_link" {
            let existing =
                self.shared.lock().unwrap().tabs.iter().find(|(_, tab)| tab.url == url).map(|(id, _)| id.clone());
            if let Some(existing) = existing {
                return Ok(BrowserToolCommandResult {
                    state: self.get_state(workspace_id),
                    tab_id: Some(existing),
                    value: None,
                    snapshot: None,
                    recording: None,
                });
            }
        }
        let mut shared = self.shared.lock().unwrap();
        shared.opened += 1;
        let tab_id = format!("tab-{}", shared.opened);
        shared.tabs.push((tab_id.clone(), FakeTab { url: url.clone(), document_revision: "1".to_owned(), hold: None }));
        drop(shared);
        Ok(BrowserToolCommandResult {
            state: self.get_state(workspace_id),
            tab_id: Some(tab_id),
            value: None,
            snapshot: None,
            recording: None,
        })
    }

    fn get_approval_target(&self, workspace_id: &str, tab_id: Option<&str>) -> BrowserApprovalTarget {
        let tab_id = tab_id.expect("tab id");
        let found = {
            let shared = self.shared.lock().unwrap();
            shared
                .tabs
                .iter()
                .find(|(id, _)| id == tab_id)
                .map(|(_, tab)| (tab.url.clone(), tab.document_revision.clone()))
        };
        let Some((url, document_revision)) = found else {
            panic!("Tab closed.");
        };
        BrowserApprovalTarget {
            workspace_id: workspace_id.to_owned(),
            tab_id: tab_id.to_owned(),
            url,
            document_revision,
            control_revision: 0,
        }
    }

    fn has_owner(&self, _workspace_id: &str) -> bool {
        self.shared.lock().unwrap().shown_in.is_some()
    }

    fn transfer_owner(&self, workspace_id: &str, owner: BotBrowserOwner) {
        assert_eq!(workspace_id, WORKSPACE);
        self.shared.lock().unwrap().shown_in = Some(owner);
    }

    fn hold(&self, workspace_id: &str, tab_id: &str, hold_id: &str, reason: BrowserHoldReason, _show: bool) {
        assert_eq!(workspace_id, WORKSPACE);
        let mut shared = self.shared.lock().unwrap();
        let (_, tab) = shared.tabs.iter_mut().find(|(id, _)| id == tab_id).expect("tab");
        tab.hold = Some((hold_id.to_owned(), reason));
    }

    fn release(&self, workspace_id: &str, hold_id: &str) {
        assert_eq!(workspace_id, WORKSPACE);
        for (_, tab) in &mut self.shared.lock().unwrap().tabs {
            if tab.hold.as_ref().is_some_and(|(id, _)| id == hold_id) {
                tab.hold = None;
            }
        }
    }
}

struct SetupOptions {
    browser_access: bool,
    owner: Option<u64>,
    window: Option<u64>,
    workspace: Option<Option<String>>,
}

impl Default for SetupOptions {
    fn default() -> Self {
        Self { browser_access: true, owner: None, window: None, workspace: None }
    }
}

struct Setup {
    browser: Arc<FakeBrowser>,
    handoffs: BotHandoffs,
    open: BotBrowserHandoffOpener,
}

impl Setup {
    fn new(options: SetupOptions) -> Self {
        let browser = FakeBrowser::new(options.owner.map(owner));
        let handoffs = BotHandoffs::new();
        let service_browser = Arc::clone(&browser);
        let workspace = options.workspace.unwrap_or_else(|| Some(WORKSPACE.to_owned()));
        let window = options.window;
        let browser_access = options.browser_access;
        let open = create_bot_browser_handoff_opener(BotBrowserHandoffDeps {
            service: Arc::new(move || {
                let browser = Arc::clone(&service_browser);
                Box::pin(async move { Ok(browser as Arc<dyn BotBrowserService>) })
            }),
            handoffs: handoffs.clone(),
            workspace: Arc::new(move |_| {
                let workspace = workspace.clone();
                Box::pin(async move { Ok(workspace) })
            }),
            has_browser_access: Arc::new(move |_| Box::pin(async move { browser_access })),
            mint_owner: Arc::new(move || window.map(owner)),
            on_release_error: None,
        });
        Self { browser, handoffs, open }
    }

    fn ask(
        &self,
        wait_id: &str,
        kind: BotHandoffKind,
    ) -> (
        aiden_bot_runtime::error::BotSignal,
        std::pin::Pin<
            Box<dyn std::future::Future<Output = BotResult<aiden_bot_runtime::contracts::BotHandoffAnswer>> + Send>,
        >,
    ) {
        let controller = aiden_bot_runtime::error::BotSignal::new();
        let answer = self.handoffs.request(BotHandoffRequest {
            bot_id: BOT.to_owned(),
            wait_id: wait_id.to_owned(),
            tool_call_id: format!("call-{wait_id}"),
            kind,
            action: "Sign in to github.com".to_owned(),
            why: None,
            open: Some(HandoffOpenUrl { url: "https://github.com".to_owned() }),
            origin: None,
            target: None,
            source: BotHandoffSource::Tool,
            rule: None,
            browser_target: None,
            signal: Some(controller.clone()),
        });
        (controller, answer)
    }

    async fn run(&self, wait_id: &str, url: Option<&str>, hold: &str, owner: Option<BotBrowserOwner>) -> bool {
        (self.open)(BOT.to_owned(), wait_id.to_owned(), url.map(str::to_owned), hold.to_owned(), owner).await.unwrap()
    }
}

fn owner(id: u64) -> BotBrowserOwner {
    BotBrowserOwner::new(id, format!("document-{id}"))
}

async fn settled() {
    tokio::time::sleep(Duration::from_millis(2)).await;
}

/// ts: a sign-in opens a shown tab in the Bot's browser, held for the person until they answer
#[tokio::test]
async fn a_sign_in_opens_a_shown_tab_in_the_bots_browser_held_for_the_person_until_they_answer() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let (_controller, card) = setup.ask("wait-1", BotHandoffKind::SignIn);
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert_eq!(
        setup.browser.created(),
        vec![(json!({ "action": "create", "url": "https://github.com", "show": true }), "user".to_owned())]
    );
    assert_eq!(setup.browser.held_by("tab-1"), Some(("wait-1".to_owned(), BrowserHoldReason::SignIn)));
    setup.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    card.await.unwrap();
    settled().await;
    assert_eq!(setup.browser.held_by("tab-1"), None, "the Bot has its tab back");
}

/// rust-only: the window answers a card outside a runtime, and the Bot gets its tab back then too
#[tokio::test]
async fn an_answer_from_a_thread_without_a_runtime_gives_the_tab_back() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let (_controller, _card) = setup.ask("wait-1", BotHandoffKind::SignIn);
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    let handoffs = setup.handoffs.clone();
    std::thread::spawn(move || handoffs.answer(BOT, "wait-1", &json!({ "outcome": "skipped" }))).join().unwrap();
    for _ in 0..500 {
        if setup.browser.held_by("tab-1").is_none() {
            return;
        }
        settled().await;
    }
    panic!("the tab is still held");
}

/// ts: a withdrawn card releases its tab, and another card's tab stays held
#[tokio::test]
async fn a_withdrawn_card_releases_its_tab_and_another_cards_tab_stays_held() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let (first_controller, first_card) = setup.ask("wait-1", BotHandoffKind::SignIn);
    let _second = setup.ask("wait-2", BotHandoffKind::Action);
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert!(setup.run("wait-2", Some("https://shop.example.com/cart"), "handoff", None).await);
    first_controller.abort("Stopped");
    first_card.await.unwrap_err();
    settled().await;
    assert_eq!(setup.browser.held_by("tab-1"), None);
    assert_eq!(setup.browser.held_by("tab-2"), Some(("wait-2".to_owned(), BrowserHoldReason::Handoff)));
}

/// ts: a card that settled while its tab opened doesn't leave the tab held
#[tokio::test]
async fn a_card_that_settled_while_its_tab_opened_doesnt_leave_the_tab_held() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let (_controller, card) = setup.ask("wait-1", BotHandoffKind::SignIn);
    let handoffs = setup.handoffs.clone();
    setup.browser.set_on_command(Some(Arc::new(move || {
        handoffs.answer(BOT, "wait-1", &json!({ "outcome": "skipped" }));
    })));
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    card.await.unwrap();
    settled().await;
    assert_eq!(setup.browser.held_by("tab-1"), None);
}

/// ts: the window whose Open was pressed shows the tab; without one, the window already showing it, else the current one
#[tokio::test]
async fn the_window_whose_open_was_pressed_shows_the_tab_without_one_the_window_already_showing_it_else_the_current_one()
 {
    let pressed = Setup::new(SetupOptions { owner: Some(1), window: Some(3), ..SetupOptions::default() });
    let _ = pressed.ask("wait-1", BotHandoffKind::SignIn);
    assert!(pressed.run("wait-1", Some("https://github.com"), "sign_in", Some(owner(2))).await);
    assert_eq!(pressed.browser.shown_in(), Some(2));

    let from_phone = Setup::new(SetupOptions { owner: Some(1), window: Some(3), ..SetupOptions::default() });
    let _ = from_phone.ask("wait-1", BotHandoffKind::SignIn);
    assert!(from_phone.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert_eq!(from_phone.browser.shown_in(), Some(1), "the Bot's browser stays where it is shown");

    let unshown = Setup::new(SetupOptions { window: Some(3), ..SetupOptions::default() });
    let _ = unshown.ask("wait-1", BotHandoffKind::SignIn);
    assert!(unshown.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert_eq!(unshown.browser.shown_in(), Some(3));
}

/// ts: nothing opens with no window, for a Bot that is gone, or for an action card of a Bot without the browser
#[tokio::test]
async fn nothing_opens_with_no_window_for_a_bot_that_is_gone_or_for_an_action_card_of_a_bot_without_the_browser() {
    let no_window = Setup::new(SetupOptions::default());
    let _ = no_window.ask("wait-1", BotHandoffKind::SignIn);
    assert!(!no_window.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert!(no_window.browser.created().is_empty());

    let gone = Setup::new(SetupOptions { owner: Some(1), workspace: Some(None), ..SetupOptions::default() });
    assert!(!gone.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert!(gone.browser.created().is_empty());

    let no_access = Setup::new(SetupOptions { owner: Some(1), browser_access: false, ..SetupOptions::default() });
    let _ = no_access.ask("wait-1", BotHandoffKind::Action);
    assert!(!no_access.run("wait-1", Some("https://shop.example.com/cart"), "handoff", None).await);
    assert!(no_access.browser.created().is_empty());
    let _ = no_access.ask("wait-2", BotHandoffKind::SignIn);
    assert!(no_access.run("wait-2", Some("https://github.com"), "sign_in", None).await);
}

/// ts: an action card's Open shows the Bot's tab already on that page and holds it, rather than opening another
#[tokio::test]
async fn an_action_cards_open_shows_the_bots_tab_already_on_that_page_and_holds_it_rather_than_opening_another() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    setup.browser.add_tab("tab-0", "https://shop.example.com/cart");
    let _ = setup.ask("wait-1", BotHandoffKind::Action);
    assert!(setup.run("wait-1", Some("https://shop.example.com/cart"), "handoff", None).await);
    assert_eq!(
        setup.browser.created(),
        vec![(json!({ "action": "open_link", "url": "https://shop.example.com/cart" }), "user".to_owned())]
    );
    assert_eq!(setup.browser.tabs().len(), 1);
    assert_eq!(setup.browser.held_by("tab-0"), Some(("wait-1".to_owned(), BrowserHoldReason::Handoff)));
}

/// ts: a step that names no page holds the tab the Bot is on, as it is, and opens nothing without one
#[tokio::test]
async fn a_step_that_names_no_page_holds_the_tab_the_bot_is_on_as_it_is_and_opens_nothing_without_one() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let (_controller, card) = setup.ask("wait-1", BotHandoffKind::Action);
    assert!(!setup.run("wait-1", None, "handoff", None).await, "no tab yet: nothing to hold");
    assert!(setup.browser.created().is_empty());
    setup.browser.add_tab("tab-9", "https://shop.example/checkout");
    assert!(setup.run("wait-1", None, "handoff", None).await);
    assert_eq!(setup.browser.created(), vec![(json!({ "action": "select", "tabId": "tab-9" }), "user".to_owned())]);
    assert_eq!(
        setup.browser.tabs().iter().find(|(id, _)| id == "tab-9").unwrap().1.url,
        "https://shop.example/checkout"
    );
    assert_eq!(setup.browser.held_by("tab-9"), Some(("wait-1".to_owned(), BrowserHoldReason::Handoff)));
    assert!(!setup.run("wait-2", None, "sign_in", None).await, "a sign-in always names its page");
    setup.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    card.await.unwrap();
    settled().await;
    assert_eq!(setup.browser.held_by("tab-9"), None);
}

/// ts: Open again on the same card brings back the tab it opened; once the person closed it, the page opens again
#[tokio::test]
async fn open_again_on_the_same_card_brings_back_the_tab_it_opened_once_the_person_closed_it_the_page_opens_again() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let (_controller, card) = setup.ask("wait-1", BotHandoffKind::SignIn);
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert_eq!(
        setup.browser.created().into_iter().map(|(command, _)| command).collect::<Vec<_>>(),
        vec![
            json!({ "action": "create", "url": "https://github.com", "show": true }),
            json!({ "action": "select", "tabId": "tab-1" })
        ]
    );
    assert_eq!(setup.browser.tabs().len(), 1);
    setup.browser.delete_tab("tab-1");
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert_eq!(
        setup.browser.created().last().unwrap().0,
        json!({ "action": "create", "url": "https://github.com", "show": true })
    );
    assert_eq!(setup.browser.held_by("tab-2"), Some(("wait-1".to_owned(), BrowserHoldReason::SignIn)));
    setup.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    card.await.unwrap();
    settled().await;
    assert_eq!(setup.browser.held_by("tab-2"), None);
}

/// ts: a card asked again under the same wait id keeps the tab the person is using, and Open brings it back
#[tokio::test]
async fn a_card_asked_again_under_the_same_wait_id_keeps_the_tab_the_person_is_using_and_open_brings_it_back() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let _old = setup.ask("wait-1", BotHandoffKind::SignIn);
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    let (_controller, again) = setup.ask("wait-1", BotHandoffKind::SignIn);
    settled().await;
    assert_eq!(
        setup.browser.held_by("tab-1"),
        Some(("wait-1".to_owned(), BrowserHoldReason::SignIn)),
        "the person is still signing in there"
    );
    assert!(setup.run("wait-1", Some("https://github.com"), "sign_in", None).await);
    assert_eq!(setup.browser.tabs().len(), 1, "Open shows the tab the person was using");
    assert_eq!(setup.browser.created().last().unwrap().0, json!({ "action": "select", "tabId": "tab-1" }));
    setup.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    again.await.unwrap();
    settled().await;
    assert_eq!(setup.browser.held_by("tab-1"), None, "answered, the tab goes back to the Bot");
}

/// ts: a tab two cards opened stays held until neither waits, whichever settles first
#[tokio::test]
async fn a_tab_two_cards_opened_stays_held_until_neither_waits_whichever_settles_first() {
    for first in ["wait-1", "wait-2"] {
        let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
        let (_c1, card1) = setup.ask("wait-1", BotHandoffKind::Action);
        let (_c2, card2) = setup.ask("wait-2", BotHandoffKind::Action);
        let mut cards = vec![card1, card2];
        assert!(setup.run("wait-1", Some("https://shop.example.com/cart"), "handoff", None).await);
        assert!(setup.run("wait-2", Some("https://shop.example.com/cart"), "handoff", None).await);
        assert_eq!(setup.browser.tabs().len(), 1);
        let first_index = if first == "wait-1" { 0 } else { 1 };
        let second_index = 1 - first_index;
        let second = if first == "wait-1" { "wait-2" } else { "wait-1" };
        setup.handoffs.answer(BOT, first, &json!({ "outcome": "done" }));
        cards.remove(first_index).await.unwrap();
        settled().await;
        assert_eq!(
            setup.browser.held_by("tab-1"),
            Some((second.to_owned(), BrowserHoldReason::Handoff)),
            "{first} settled first: {second} still waits"
        );
        setup.handoffs.answer(BOT, second, &json!({ "outcome": "done" }));
        let _ = second_index;
        cards.remove(0).await.unwrap();
        settled().await;
        assert_eq!(setup.browser.held_by("tab-1"), None);
    }
}

/// ts: a rule holds the probed document even when another tab has the same URL
#[tokio::test]
async fn a_rule_holds_the_probed_document_even_when_another_tab_has_the_same_url() {
    let setup = Setup::new(SetupOptions { owner: Some(1), ..SetupOptions::default() });
    let url = "https://shop.example/cart";
    setup.browser.add_tab("first", url);
    setup.browser.add_tab("second", url);
    let target = setup.browser.get_approval_target(WORKSPACE, Some("second"));
    let ask = |wait_id: &'static str| {
        setup.handoffs.request(BotHandoffRequest {
            bot_id: BOT.to_owned(),
            wait_id: wait_id.to_owned(),
            tool_call_id: wait_id.to_owned(),
            kind: BotHandoffKind::Action,
            action: "Finish checkout".to_owned(),
            why: None,
            open: Some(HandoffOpenUrl { url: url.to_owned() }),
            origin: None,
            target: Some(BotHandoffTarget::Browser),
            source: BotHandoffSource::Rule,
            rule: None,
            browser_target: Some(target.clone()),
            signal: None,
        })
    };
    let first = ask("purchase");
    assert!(setup.run("purchase", Some(url), "handoff", None).await);
    assert_eq!(setup.browser.held_by("first"), None);
    assert_eq!(setup.browser.held_by("second").map(|(id, _)| id), Some("purchase".to_owned()));
    setup.browser.delete_tab("second");
    assert!(!setup.run("purchase", Some(url), "handoff", None).await);
    assert_eq!(setup.browser.held_by("first"), None);
    setup.handoffs.answer(BOT, "purchase", &json!({ "outcome": "skipped" }));
    first.await.unwrap();

    setup.browser.add_tab("second", url);
    setup.browser.set_tab_revision("second", "2");
    let stale = ask("stale");
    assert!(!setup.run("stale", Some(url), "handoff", None).await, "a same-URL navigation replaced the document");
    assert_eq!(setup.browser.held_by("second"), None);
    setup.handoffs.answer(BOT, "stale", &json!({ "outcome": "skipped" }));
    stale.await.unwrap();
}
