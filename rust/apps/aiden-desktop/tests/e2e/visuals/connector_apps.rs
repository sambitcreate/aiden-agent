//! Connectors' apps (MCP Apps) in the running app: a stdio connector's tool shows its app under
//! the call, the app talks to Aiden from its guest page, and what it asks for goes through the same
//! rules as the chat. The browser engine is a fake, so the test speaks for the page; the page
//! itself is covered in `aiden-browser` (`guest_page.rs`) and `browser_shared_sandbox.rs`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_rules::{ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleTarget};
use aiden_approvals::rules_page::{ApprovalRuleBook, file_approval_rule_store};
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::guest_page::{GuestPage, GuestPageEvent};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::Object;
use aiden_mcp::apps::store::{McpAppAddInput, McpAppStore};
use aiden_shared::mcp_apps::{McpAppCsp, McpAppToolInfo, mcp_app_bot_chat_id};
use aiden_shell::host::SidebarHost as _;
use serde_json::{Value, json};

use crate::mcp_turn::add_fixture_server;

type EngineResult<T> = Result<T, BrowserEngineError>;

/// A browser engine whose guest pages say what the test tells them to.
#[derive(Default)]
struct AppPages {
    opened: Mutex<Vec<GuestPage>>,
    said: Mutex<HashMap<String, Vec<GuestPageEvent>>>,
    heard: Mutex<Vec<(String, Value)>>,
}

fn not_a_browser<T>() -> EngineResult<T> {
    Err(BrowserEngineError::CommandFailed("not a browser".to_owned()))
}

impl BrowserEngine for AppPages {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        _url: Option<&str>,
    ) -> EngineResult<EnginePageInfo> {
        not_a_browser()
    }
    fn navigate(&self, _tab_id: &str, _url: &str) -> EngineResult<EnginePageInfo> {
        not_a_browser()
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> EngineResult<EnginePageInfo> {
        not_a_browser()
    }
    fn go_back(&self, _tab_id: &str) -> EngineResult<EnginePageInfo> {
        not_a_browser()
    }
    fn go_forward(&self, _tab_id: &str) -> EngineResult<EnginePageInfo> {
        not_a_browser()
    }
    fn close_page(&self, _tab_id: &str) -> EngineResult<()> {
        Ok(())
    }
    fn snapshot(&self, _tab_id: &str, _tab: &BrowserTab, _include_image: bool) -> EngineResult<BrowserSnapshot> {
        not_a_browser()
    }
    fn interact(&self, tab_id: &str, _action: &str, args: Value) -> EngineResult<Value> {
        let expression = args["expression"].as_str().unwrap_or_default();
        let posted = expression.strip_prefix("window.__aidenGuestPost?.(").and_then(|rest| rest.strip_suffix(')'));
        if let Some(message) = posted {
            self.heard.lock().unwrap().push((tab_id.to_owned(), serde_json::from_str(message).expect("a message")));
        }
        Ok(json!({}))
    }
    fn create_guest_page(&self, page: &GuestPage) -> EngineResult<()> {
        self.opened.lock().unwrap().push(page.clone());
        Ok(())
    }
    fn take_guest_events(&self, tab_id: &str) -> Vec<GuestPageEvent> {
        self.said.lock().unwrap().remove(tab_id).unwrap_or_default()
    }
}

impl AppPages {
    fn opened(&self) -> usize {
        self.opened.lock().unwrap().len()
    }
    fn say(&self, tab: &str, message: &Value) {
        let event = GuestPageEvent::Message(message.clone());
        self.said.lock().unwrap().entry(tab.to_owned()).or_default().push(event);
    }
    fn answer(&self, tab: &str, id: u64) -> Option<Value> {
        let heard = self.heard.lock().unwrap();
        heard.iter().rev().find(|(to, message)| to == tab && message["id"] == id).map(|(_, message)| message.clone())
    }
    fn notified(&self, tab: &str, method: &str) -> Option<Value> {
        let heard = self.heard.lock().unwrap();
        let note = heard.iter().find(|(to, message)| to == tab && message["method"] == method);
        note.map(|(_, message)| message["params"].clone())
    }
}

/// One connector's app on screen, spoken for by the test.
struct Board {
    pages: Arc<AppPages>,
    tab: String,
    next: u64,
}

impl Board {
    /// The page last opened, once its handshake with Aiden is done.
    fn open(app: &mut AppHarness, pages: &Arc<AppPages>) -> Self {
        let page = pages.opened.lock().unwrap().last().expect("an app's page").clone();
        let mut board = Self { pages: Arc::clone(pages), tab: page.tab_id, next: 0 };
        let hello = board.ask(app, "ui/initialize", json!({ "appInfo": { "name": "Board", "version": "1" } }));
        assert_eq!(hello["result"]["hostInfo"]["name"], "aiden-agent");
        board.tell(app, "ui/notifications/initialized", json!({}));
        board
    }
    fn tell(&self, app: &mut AppHarness, method: &str, params: Value) {
        self.pages.say(&self.tab, &json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        app.pump();
    }
    fn request(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        self.pages.say(&self.tab, &json!({ "jsonrpc": "2.0", "id": self.next, "method": method, "params": params }));
        self.next
    }
    fn answer(&self, app: &mut AppHarness, id: u64) -> Value {
        app.wait_until("Aiden's answer to the app", |_| self.pages.answer(&self.tab, id).is_some());
        self.pages.answer(&self.tab, id).expect("answered")
    }
    fn ask(&mut self, app: &mut AppHarness, method: &str, params: Value) -> Value {
        let id = self.request(method, params);
        self.answer(app, id)
    }
}

fn launch(calls: &std::path::Path) -> (AppHarness, Arc<AppPages>) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Boards"));
    app.finish_lm_studio_onboarding();
    add_fixture_server(&app, &["--apps", &calls.to_string_lossy()]);
    // A turn goes on without a connector that is not up in time.
    crate::mcp_turn::connect_as_a_save_does(&mut app, "mcp-fixture");
    let pages = use_pages(&mut app);
    (app, pages)
}

fn use_pages(app: &mut AppHarness) -> Arc<AppPages> {
    let pages = Arc::new(AppPages::default());
    let engine: Arc<dyn BrowserEngine> = Arc::clone(&pages) as Arc<dyn BrowserEngine>;
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    pages
}

fn show_board(app: &AppHarness, prompt: &str, reply: &str) {
    let mut arguments = Object::new();
    arguments.insert("card", aiden_json::Value::from("card-1"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "fixture__show_board".to_owned(), arguments }],
            final_text: reply.to_owned(),
        })
        .expect("script the turn");
}

fn calls_in(log: &PathBuf) -> Vec<String> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.lines().filter_map(|line| line.split(' ').next()).map(str::to_owned).collect()
}

fn stored_apps(app: &AppHarness) -> usize {
    std::fs::read_dir(app.paths().user_data.join("mcp-apps")).map_or(0, |files| files.flatten().count())
}

/// An app whose owner's delete never reached it.
fn left_app() -> McpAppAddInput {
    McpAppAddInput {
        generation_id: "gen-left".to_owned(),
        tool_call_id: "call-left".to_owned(),
        server_id: "mcp-fixture".to_owned(),
        server_name: "Fixture".to_owned(),
        resource_uri: "ui://fixture/board".to_owned(),
        tool: McpAppToolInfo { name: "show_board".to_owned(), title: None, description: None, input_schema: None },
        tool_input: serde_json::Map::new(),
        tool_result: serde_json::Map::new(),
        csp: McpAppCsp::default(),
        prefers_border: None,
        html: Some("<p>Board</p>".to_owned()),
        unattended: false,
    }
}

fn create_board_bot(app: &mut AppHarness) {
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    let input = CreateBotApplicationInput {
        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: Some("bot-board".to_owned()),
        bot: BotCreateInput::new("Kanban", "Keeps the board."),
        preset_id: None,
        source: Some("e2e".to_owned()),
        access: None,
        grant_full_web_search: true,
    };
    app.state().services.bots.runtime.app_service.create_bot(input).expect("create the Bot");
}

/// Confirms the ask on screen once its button is armed.
fn confirm(app: &mut AppHarness, ask: &str, button: &str) {
    app.wait_until("the ask", |a| a.role("group", ask).is_some());
    assert!(app.is_disabled("button", button), "the button waits before it can be pressed");
    app.advance_clock(1_000);
    app.click_button(button);
}

/// rust-only: a connector's app shows under its call, runs reads, asks before a change, obeys a
/// Block rule, tells the model what it shows, and sends only a confirmed message (`mcp-apps.md`)
#[test]
fn a_connectors_app_runs_in_its_chat_under_the_chats_rules() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("calls.log");
    let (mut app, pages) = launch(&log);
    show_board(&app, "Show me the board", "Here is the board.");
    app.send("Show me the board");
    app.wait_for_reply("Here is the board.");
    app.wait_until("the live turn's app opens on its own", |_| pages.opened() == 1);

    // The page: the connector's own document under Aiden's policy, and only the declared origin.
    let page = pages.opened.lock().unwrap()[0].clone();
    assert!(page.document.contains("connect-src https://api.example.org"), "{}", page.document);
    assert!(page.document.contains("Board</body>"));
    assert_eq!(page.allowed_origins, ["https://api.example.org"]);
    assert!(app.role("document", "Board").is_some());

    let mut board = Board::open(&mut app, &pages);
    app.wait_until("the app is told its call", |_| {
        pages.notified(&page.tab_id, "ui/notifications/tool-result").is_some()
    });
    let input = pages.notified(&page.tab_id, "ui/notifications/tool-input").expect("the call's arguments");
    assert_eq!(input["arguments"]["card"], "card-1");
    let result = pages.notified(&page.tab_id, "ui/notifications/tool-result").expect("the call's result");
    assert_eq!(result["content"][0]["text"], "show_board done");

    // A read runs at once.
    let read = board.ask(&mut app, "tools/call", json!({ "name": "list_cards", "arguments": {} }));
    assert_eq!(read["result"]["content"][0]["text"], "list_cards done");
    assert_eq!(calls_in(&log), ["show_board", "list_cards"]);

    // A change shows every argument and waits for Run.
    let change = json!({ "name": "move_card", "arguments": { "card": "card-9" } });
    let waiting = board.request("tools/call", change.clone());
    app.wait_until("the approval card", |a| a.role("group", "Board wants to use a tool").is_some());
    assert!(app.has_text("Run Move card?") && app.has_text_containing("card-9"));
    assert_eq!(calls_in(&log), ["show_board", "list_cards"], "nothing ran before Run");
    confirm(&mut app, "Board wants to use a tool", "Run");
    assert_eq!(board.answer(&mut app, waiting)["result"]["content"][0]["text"], "move_card done");
    assert_eq!(calls_in(&log), ["show_board", "list_cards", "move_card"]);

    // Deny answers the app without running anything.
    let denied = board.request("tools/call", change.clone());
    app.wait_until("the second card", |a| a.role("group", "Board wants to use a tool").is_some());
    app.click_button("Deny");
    assert!(board.answer(&mut app, denied)["error"]["message"].is_string());

    // A Block rule added since stops it with no card; the reason stays in Aiden.
    let root = app.paths().user_data.clone();
    ApprovalRuleBook::new(Arc::new(file_approval_rule_store(move || root.clone(), || 0)))
        .add(&ApprovalRuleAddInput {
            target: ApprovalRuleTarget::ConnectorTool {
                server_id: "mcp-fixture".to_owned(),
                tool: "move_card".to_owned(),
            },
            decision: ApprovalRuleDecision::Block,
            owner: None,
            hand_off: false,
            label: None,
        })
        .expect("add the rule");
    let refused = board.ask(&mut app, "tools/call", change);
    let told = refused["error"]["message"].as_str().unwrap_or_default().to_owned();
    assert!(!told.contains("Approvals"), "{told}");
    app.wait_until("Aiden's notice", |a| {
        a.has_text_containing("A Block rule in Settings → Approvals & Automation → Approvals stops this.")
    });
    assert_eq!(calls_in(&log), ["show_board", "list_cards", "move_card"]);

    // What the app says it shows reaches the model with the next message; its message waits for Send.
    let context = json!({ "content": [{ "type": "text", "text": "Card 9 is selected" }] });
    assert!(board.ask(&mut app, "ui/update-model-context", context)["result"].is_object());
    let text = "Summarize card 9";
    show_board(&app, text, "Card 9 is done.");
    let content = json!({ "role": "user", "content": [{ "type": "text", "text": text }] });
    let message = board.request("ui/message", content);
    app.wait_until("the message's chip", |a| a.role("group", "Request from Board").is_some());
    let asked = |app: &AppHarness| {
        app.provider.requests().iter().map(|request| aiden_json::to_string(&request.body)).collect::<Vec<_>>()
    };
    assert!(!asked(&app).iter().any(|body| body.contains(text)), "nothing was sent before Send");
    confirm(&mut app, "Request from Board", "Send");
    assert!(board.answer(&mut app, message)["result"].is_object());
    app.wait_for_reply("Card 9 is done.");
    let bodies = asked(&app);
    let body = bodies.iter().find(|body| body.contains(text)).expect("the message reached the model");
    assert!(body.contains("mcp_app_context server=") && body.contains("Card 9 is selected"), "{body}");
}

/// rust-only: a reopened chat's app waits behind Open app and then shows its saved page without the
/// connector; deleting the chat deletes what was saved
#[test]
fn a_saved_app_waits_to_be_opened_and_goes_with_its_chat() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("calls.log");
    let (mut app, pages) = launch(&log);
    show_board(&app, "Show me the board", "Here is the board.");
    app.send("Show me the board");
    app.wait_for_reply("Here is the board.");
    app.wait_until("the live turn's app", |_| pages.opened() == 1);
    assert_eq!(stored_apps(&app), 1);

    let mut app = app.relaunch();
    let pages = use_pages(&mut app);
    let chat_id = app.state().services.chats.list(None).expect("chats")[0]
        .get("id")
        .and_then(aiden_json::Value::as_str)
        .expect("a saved chat")
        .to_owned();
    let chat = chat_id.clone();
    app.h.update(move |s, tx| s.open_chat(&chat, tx));
    app.wait_until("the saved app's row", |a| a.button("Open app").is_some());
    assert!(app.has_text("Board · Fixture"));
    assert_eq!(pages.opened(), 0, "a saved app never opens on its own");
    app.click_button("Open app");
    app.wait_until("the saved page", |_| pages.opened() == 1);
    Board::open(&mut app, &pages);
    assert_eq!(calls_in(&log), ["show_board"], "the connector was not asked again");

    app.h.update(move |s, _| s.delete_chat(&chat_id).expect("delete the chat"));
    app.wait_until("its saved apps go", |a| stored_apps(a) == 0);
}

/// rust-only: a Bot's app shows in the Bot's chat, asks before a change under the Bot's rules, and
/// sends its confirmed message to the Bot
#[test]
fn a_bots_app_runs_in_the_bots_chat() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("calls.log");
    let (mut app, pages) = launch(&log);
    create_board_bot(&mut app);
    app.click_role("button", "Bots");
    app.wait_until("the Bot is listed", |a| a.starting_with("button", "Kanban").is_some());
    app.click_starting("button", "Kanban");

    show_board(&app, "Show me the board", "Here is the board.");
    app.fill("bcp-composer", "Show me the board");
    app.press("Enter");
    app.wait_until("the Bot's reply", |a| a.has_text_containing("Here is the board."));
    app.wait_until("the Bot's app opens", |_| pages.opened() == 1);
    let mut board = Board::open(&mut app, &pages);

    let waiting = board.request("tools/call", json!({ "name": "move_card", "arguments": { "card": "card-9" } }));
    confirm(&mut app, "Board wants to use a tool", "Run");
    assert_eq!(board.answer(&mut app, waiting)["result"]["content"][0]["text"], "move_card done");

    let text = "Summarize card 9";
    show_board(&app, text, "Card 9 is done.");
    app.h.update(|s, _| s.bots_ui.chat_pane.draft = "half a thought".to_owned());
    let content = json!({ "role": "user", "content": [{ "type": "text", "text": text }] });
    let message = board.request("ui/message", content);
    confirm(&mut app, "Request from Board", "Send");
    assert!(board.answer(&mut app, message)["result"].is_object());
    app.wait_until("the Bot answers the app's message", |a| a.has_text_containing("Card 9 is done."));
    assert_eq!(app.state().bots_ui.chat_pane.draft, "half a thought", "the composer is left alone");
}

/// rust-only: the sweep after a crash removes a deleted Bot's and a deleted chat's apps and keeps a
/// live Bot's and chat's
#[test]
fn a_launch_removes_the_apps_whose_bot_or_chat_is_gone() {
    let temp = tempfile::tempdir().unwrap();
    let (mut app, pages) = launch(&temp.path().join("calls.log"));
    show_board(&app, "Show me the board", "Here is the board.");
    app.send("Show me the board");
    app.wait_for_reply("Here is the board.");
    app.wait_until("the live turn's app", |_| pages.opened() == 1);
    create_board_bot(&mut app);
    let chats = app.state().services.chats.list(None).expect("chats");
    let chat_id = chats[0].get("id").and_then(aiden_json::Value::as_str).expect("a saved chat").to_owned();
    let (kept, gone) = (mcp_app_bot_chat_id("bot-board"), mcp_app_bot_chat_id("bot-gone"));
    let store = McpAppStore::at(&app.paths().user_data);
    for owner in [kept.as_str(), gone.as_str(), "chat-gone"] {
        store.add(owner, left_app()).expect("an app left behind");
    }
    assert_eq!(stored_apps(&app), 4);

    let mut app = app.relaunch();
    app.h.update({
        let chat_id = chat_id.clone();
        move |s, tx| s.open_chat(&chat_id, tx)
    });
    app.wait_until("the apps left behind go", |a| stored_apps(a) == 2);
    for (owner, apps) in [(chat_id.as_str(), 1), (&kept, 1), (&gone, 0), ("chat-gone", 0)] {
        assert_eq!(store.index(owner).expect("readable").len(), apps, "{owner}");
    }
}

/// The newest thing the model was asked with, as the person's message.
fn last_asked(app: &AppHarness) -> String {
    let requests = app.provider.requests();
    let bodies = requests.iter().rev().filter(|request| request.url.ends_with("/chat/completions"));
    let messages = bodies.filter_map(|request| request.body.get("messages").and_then(aiden_json::Value::as_array));
    let role = |message: &aiden_json::Value| message.get("role").and_then(aiden_json::Value::as_str) == Some("user");
    messages
        .filter_map(|all| all.iter().rfind(|message| role(message)))
        .map(aiden_json::to_string)
        .next()
        .unwrap_or_default()
}

/// rust-only: an app's message is words for the model, never one of Aiden's commands, whether it is
/// sent at once or waits in the composer behind a running reply (main's `sendVisualPrompt` sends
/// `{ text }`; only the composer reads commands)
#[test]
fn an_apps_message_never_runs_a_command() {
    let temp = tempfile::tempdir().unwrap();
    let (mut app, pages) = launch(&temp.path().join("calls.log"));
    show_board(&app, "Show me the board", "Here is the board.");
    app.send("Show me the board");
    app.wait_for_reply("Here is the board.");
    app.wait_until("the live turn's app", |_| pages.opened() == 1);
    // Tall enough that the app and what it asks stay on screen below the later replies.
    app.resize((1280.0, 2400.0));
    let mut board = Board::open(&mut app, &pages);
    let chat = app.state().composer_chat_id();
    let ran = temp.path().join("ran");
    let words = |app: &AppHarness, text: &str, reply: &str| {
        let script = ToolScenario { prompt: text.to_owned(), calls: Vec::new(), final_text: reply.to_owned() };
        app.provider.enqueue_tool_scenario(script).expect("script the turn");
    };
    let message = |text: &str| json!({ "role": "user", "content": [{ "type": "text", "text": text }] });

    let until = format!("/until touch {}", ran.display());
    let commands = [until.as_str(), "/goal Ship card 9", "/btw What is card 9?", "/visualize card 9"];
    for (n, text) in commands.into_iter().enumerate() {
        let reply = format!("Read as words {n}.");
        words(&app, text, &reply);
        // An app may ask only once in a while.
        app.advance_clock(10_000);
        let sent = board.request("ui/message", message(text));
        confirm(&mut app, "Request from Board", "Send");
        assert!(board.answer(&mut app, sent)["result"].is_object());
        app.wait_for_reply(&reply);
        assert!(last_asked(&app).contains(text), "{text}: {}", last_asked(&app));
        assert!(app.state().goal_for(&chat).is_none(), "{text} set no goal");
        assert!(app.state().turns.btw.view_for(&chat).is_none(), "{text} opened no side question");
    }

    // Behind a running reply the message waits in the composer, and pressing Send there sends words too.
    let running = app.provider.enqueue_streamed_reply("Keep talking").expect("a streamed reply");
    app.send("Keep talking");
    app.wait_until("the running reply", |a| a.button("Stop generating").is_some());
    app.advance_clock(10_000);
    let staged = board.request("ui/message", message(&until));
    confirm(&mut app, "Request from Board", "Add to draft");
    assert!(board.answer(&mut app, staged)["result"].is_object());
    let quoted = format!("> {until}");
    app.wait_until("the draft", |a| a.state().composer.edit.text == quoted);
    running.push("Done talking.");
    running.finish(false);
    app.wait_for_reply("Done talking.");
    app.wait_until("the reply settled", |a| a.state().turns.live.is_empty());
    app.click_button("Send message");
    app.wait_until("the quote reaches the model", |a| last_asked(a).contains(&quoted));
    app.wait_until("its reply settled", |a| a.state().turns.live.is_empty());
    assert!(app.state().goal_for(&chat).is_none());
    assert!(!ran.exists(), "nothing ran");
}

/// rust-only: an app's files are read from the store and written off the window's thread, one save
/// panel after the other, and the app hears how many were saved (`mcp:apps:download`)
#[test]
fn an_app_saves_its_files_where_the_person_chose() {
    let temp = tempfile::tempdir().unwrap();
    let (mut app, pages) = launch(&temp.path().join("calls.log"));
    show_board(&app, "Show me the board", "Here is the board.");
    app.send("Show me the board");
    app.wait_for_reply("Here is the board.");
    app.wait_until("the live turn's app", |_| pages.opened() == 1);
    let mut board = Board::open(&mut app, &pages);
    let file =
        |name: &str| json!({ "type": "resource", "resource": { "uri": format!("ui://fixture/{name}"), "text": name } });
    let offer = json!({ "contents": [file("one.txt"), file("two.txt"), file("three.txt")] });
    let (one, three) = (temp.path().join("one.txt"), temp.path().join("three.txt"));

    let waiting = board.request("ui/download-file", offer.clone());
    confirm(&mut app, "Request from Board", "Save…");
    app.answer_file_dialog(Some(one.clone()));
    // The second panel opens only once the first file is written. Cancelling it skips that file.
    app.wait_until("the second panel", |a| a.h.rt.file_dialog().is_some());
    assert_eq!(std::fs::read_to_string(&one).expect("the first file"), "one.txt");
    app.answer_file_dialog(None);
    app.answer_file_dialog(Some(three.clone()));
    assert!(board.answer(&mut app, waiting)["result"].is_object());
    assert_eq!(std::fs::read_to_string(&three).expect("the third file"), "three.txt");
    assert!(app.h.rt.file_dialog().is_none());

    // A file that cannot be written tells the app, and no further panel opens.
    let failing = board.request("ui/download-file", offer);
    confirm(&mut app, "Request from Board", "Save…");
    app.answer_file_dialog(Some(temp.path().join("missing").join("one.txt")));
    assert!(board.answer(&mut app, failing)["error"]["message"].is_string());
    assert!(app.h.rt.file_dialog().is_none());
}
