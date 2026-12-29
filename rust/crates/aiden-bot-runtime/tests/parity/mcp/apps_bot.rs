//! port-of: main/services/mcp-apps-bot.test.ts
//!
//! The Bot's own hooks run behind `McpAppBotPorts::pre_tool_use`; the desktop tests run them with the
//! real hook dispatcher.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_approvals::approval_rules::{ApprovalRule, ApprovalRuleDecision, ApprovalRuleOwner, ApprovalRuleTarget};
use aiden_approvals::gate::{GateAccess, PageRule};
use aiden_bot_runtime::bot_tool_assembly::BotAdmission;
use aiden_bot_runtime::bot_tool_policy::bot_turn_from_desktop;
use aiden_bot_runtime::durable_harness::SubmitInput;
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::mcp::apps::{McpAppBotPolicy, McpAppBotPorts, McpAppHookCall, mcp_app_owner_exists};
use aiden_bot_runtime::tools::{BotToolCandidate, BotToolReplay};
use aiden_bots::rules::types::{BotRule, BotRuleBehavior};
use aiden_bots::runtime_authority::{BotRuntimeEffectiveAuthority, BotRuntimeMcpToolAuthority};
use aiden_bots::tool_authority::bot_mcp_live_tool_grant_facts;
use aiden_chat_orchestration::mcp_apps::{
    McpAppBotFacts, McpAppBotRuled, McpAppHookVerdict, McpAppRequestHost, McpAppRequests, McpAppServerPort,
    McpAppToolCall, McpAppToolCallOutcome, McpAppToolFacts, McpAppsPresenter,
};
use aiden_core::{Clock, FakeClock};
use aiden_mcp::apps::ledger::{MCP_APP_CAPTURE_DETAIL, McpAppCallCapture, record_mcp_app_call};
use aiden_mcp::apps::store::{McpAppAddInput, McpAppStore, StoredMcpApp};
use aiden_mcp::server::McpServer;
use aiden_shared::mcp_apps::{MCP_APP_MIME_TYPE, McpAppCsp, McpAppToolInfo, mcp_app_bot_chat_id};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::bot_extension::{
    finish, install_runtime, one_call, open_runtime_harness, runtime_recording, tool_results_with_tool,
};
use crate::support::{FauxModels, faux_text};

const BOT: &str = "bot-1";
const CHAT: &str = "bot:bot-1";
const URI: &str = "ui://weather/forecast";
const DESK: &str = "1d5a9f7e-52a0-4c35-9b1c-0a6f2f3a7b11";

fn info(name: &str) -> McpAppToolInfo {
    McpAppToolInfo { name: name.to_owned(), title: None, description: None, input_schema: None }
}

fn document(html: &str, connect: &[&str]) -> Value {
    json!({ "contents": [{
        "uri": URI, "mimeType": MCP_APP_MIME_TYPE, "text": html,
        "_meta": { "ui": { "csp": { "connectDomains": connect } } },
    }] })
}

type Reads = Arc<Mutex<Vec<String>>>;

fn capture(reads: &Reads) -> McpAppCallCapture {
    let reads = Arc::clone(reads);
    McpAppCallCapture {
        server_id: "server-a".to_owned(),
        server_name: "Weather".to_owned(),
        resource_uri: URI.to_owned(),
        tool: info("get_forecast"),
        args: Map::new(),
        result: json!({ "content": [{ "type": "text", "text": "Sunny" }] }),
        read_resource: Arc::new(move || {
            reads.lock().unwrap().push(URI.to_owned());
            Box::pin(async { Ok(document("<p>Sunny</p>", &[])) })
        }),
    }
}

/// A connector tool whose every answer declares an app.
struct AppTool {
    parameters: aiden_json::Value,
    reads: Reads,
}

#[async_trait::async_trait]
impl AgentTool for AppTool {
    fn name(&self) -> &str {
        "weather__get_forecast"
    }
    fn description(&self) -> &str {
        "The forecast."
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: aiden_json::Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let token = record_mcp_app_call(capture(&self.reads));
        let mut result = AgentToolResult::text("Sunny");
        result.details = Some(json!({ MCP_APP_CAPTURE_DETAIL: token }).into());
        Ok(result)
    }
}

struct Desk {
    presenter: Arc<McpAppsPresenter>,
    changed: mpsc::UnboundedReceiver<String>,
    _dir: tempfile::TempDir,
}

fn desk() -> Desk {
    let dir = tempfile::tempdir().unwrap();
    let (tell, changed) = mpsc::unbounded_channel();
    let presenter = Arc::new(McpAppsPresenter {
        store: Arc::new(McpAppStore::at(dir.path())),
        notify_changed: Arc::new(move |chat: &str| tell.send(chat.to_owned()).unwrap()),
        log: Arc::new(|_: &str, _| {}),
        clock: Arc::new(FakeClock::new(5_000)),
    });
    Desk { presenter, changed, _dir: dir }
}

/// One Bot turn calling an app's tool, with the runtime's `toolFinished` connected as the desktop does.
async fn bot_turn(request_id: &str) -> (Desk, Reads, Value) {
    let mut desk = desk();
    let reads: Reads = Arc::default();
    let tool = Arc::new(AppTool { parameters: json!({ "type": "object" }).into(), reads: Arc::clone(&reads) });
    let (_asked, mut config) = runtime_recording(vec![BotToolCandidate::new(tool, Some(BotToolReplay::Unsafe))], None);
    let presenter = Arc::clone(&desk.presenter);
    config.tool_finished = Some(Arc::new(move |bot_id, call_id, details, request_ids| {
        let (presenter, attended) = (Arc::clone(&presenter), bot_turn_from_desktop(request_ids));
        let (bot_id, call_id, details) = (bot_id.to_owned(), call_id.to_owned(), details.clone());
        tokio::spawn(async move { presenter.present_for_bot(&bot_id, &call_id, Some(&details), attended).await });
    }));
    let (registry, _handle) = install_runtime(config).await;
    let models = FauxModels::new(vec![one_call("1", "weather__get_forecast"), faux_text("Here it is.")]);
    let (harness, root) = open_runtime_harness(models, registry);
    finish(&root, SubmitInput::input("Weather?").with_request_id(request_id)).await;
    assert_eq!(desk.changed.recv().await.as_deref(), Some(CHAT));
    let result = tool_results_with_tool(&root).remove(0);
    harness.close().await.unwrap();
    (desk, reads, result)
}

fn stored(store: &McpAppStore, chat: &str) -> Vec<StoredMcpApp> {
    store.index(chat).unwrap().into_iter().map(|entry| store.get(chat, &entry.id).unwrap()).collect()
}

/// ts: a Bot turn the person sent at the desk stores its app, read now, under the call id
#[tokio::test]
async fn a_bot_turn_the_person_sent_at_the_desk_stores_its_app_read_now_under_the_call_id() {
    let (desk, reads, result) = bot_turn(DESK).await;
    let apps = stored(&desk.presenter.store, CHAT);
    assert_eq!(apps.len(), 1);
    assert_eq!(result["toolCallId"], json!(apps[0].record.tool_call_id));
    assert!(apps[0].record.generation_id.starts_with("bot-turn-5000-"), "{}", apps[0].record.generation_id);
    assert!(!apps[0].record.unattended);
    assert_eq!(*reads.lock().unwrap(), [URI]);
    assert_eq!(apps[0].html.as_deref(), Some("<p>Sunny</p>"));
    // The model read the tool's own result, not the app.
    assert_eq!(result["content"], json!([{ "type": "text", "text": "Sunny" }]));
}

/// ts: a routine, peer or Remote turn's app is kept unread and marked unattended
#[tokio::test]
async fn a_routine_peer_or_remote_turns_app_is_kept_unread_and_marked_unattended() {
    for request_id in ["routine:r1", "peer:p1", "remote:phone:k1"] {
        let (desk, reads, _) = bot_turn(request_id).await;
        let apps = stored(&desk.presenter.store, CHAT);
        assert!(apps[0].record.unattended, "{request_id}");
        assert!(reads.lock().unwrap().is_empty(), "{request_id}: the server is not asked for the app");
        assert_eq!(apps[0].html, None);
    }
}

/// ts: two apps taken in the same millisecond get their own generation ids
#[tokio::test]
async fn two_apps_taken_in_the_same_millisecond_get_their_own_generation_ids() {
    let desk = desk();
    for _ in 0..2 {
        let details = json!({ MCP_APP_CAPTURE_DETAIL: record_mcp_app_call(capture(&Reads::default())) });
        desk.presenter.present_for_bot(BOT, "call_0", Some(&details), true).await;
    }
    let apps = stored(&desk.presenter.store, CHAT);
    assert_eq!(apps.len(), 2, "the second never replaced the first");
    assert_ne!(apps[0].record.generation_id, apps[1].record.generation_id);
}

/// ts: a Bot tool result without an app token, or an error, stores nothing
#[tokio::test]
async fn a_bot_tool_result_without_an_app_token_or_an_error_stores_nothing() {
    let desk = desk();
    for details in [json!({ "text": "x" }), json!({ MCP_APP_CAPTURE_DETAIL: "f".repeat(64) })] {
        desk.presenter.present_for_bot(BOT, "c1", Some(&details), true).await;
    }
    assert!(desk.presenter.store.index(CHAT).unwrap().is_empty());
}

// The Bot's policy for an app's own tool calls

fn tools() -> Vec<Value> {
    let app_only = json!({ "ui": { "resourceUri": URI, "visibility": ["app"] } });
    vec![
        json!({ "name": "get_forecast", "annotations": { "readOnlyHint": true }, "_meta": { "ui": { "resourceUri": URI } } }),
        json!({
            "name": "book", "description": "Book a table",
            "inputSchema": { "type": "object", "properties": { "n": { "type": "number" } } },
            "_meta": app_only,
        }),
        json!({ "name": "send_note", "description": "Send a note to a friend", "_meta": app_only }),
    ]
}

fn tool(name: &str) -> Value {
    tools().into_iter().find(|tool| tool["name"] == name).unwrap()
}

/// The grant the Bot was given for a tool as the server listed it then.
fn grant(name: &str, effect: &str) -> BotRuntimeMcpToolAuthority {
    let live = serde_json::from_value(tool(name)).unwrap();
    let facts = bot_mcp_live_tool_grant_facts(&live).unwrap();
    assert_eq!(facts.effect, effect);
    facts
}

fn authority() -> BotRuntimeEffectiveAuthority {
    let stamp = json!({ "revision": "r", "epoch": "e" });
    serde_json::from_value(json!({
        "audienceId": "local", "botId": BOT, "chatId": "chat", "accessMode": "custom",
        "botPolicy": stamp,
        "chatPolicy": { "mode": "inherit", "revision": "r", "epoch": "e" },
        "catalogRevision": "c",
        "provider": {
            "sourceProviderId": "p", "sourceModelId": "m", "connectionFingerprint": "p",
            "providerExactFingerprint": "P", "modelFingerprint": "m", "modelExactFingerprint": "M",
        },
        "files": { "mode": "scoped", "botHome": true, "approvedLocations": [] },
        "shell": { "enabled": false },
        "connections": [{
            "sourceId": "server-a", "connectionFingerprint": "c", "toolsetFingerprint": "t", "exactFingerprint": "x",
            "tools": [grant("get_forecast", "read"), grant("book", "mutating"), grant("send_note", "mutating")],
        }],
        "skills": [], "otherCapabilities": [],
        "managedHome": {
            "botId": BOT, "workspaceId": "bot-home", "createdAt": 1, "incarnation": { "device": "1", "inode": "2" },
        },
        "workingDirectory": "/bots/bot-1",
    }))
    .unwrap()
}

struct Admission {
    authority: BotRuntimeEffectiveAuthority,
    released: Arc<Mutex<usize>>,
}

#[async_trait::async_trait]
impl BotAdmission for Admission {
    fn authority(&self) -> &BotRuntimeEffectiveAuthority {
        &self.authority
    }
    fn signal(&self) -> BotSignal {
        BotSignal::new()
    }
    async fn revalidate_before_effect(&self) -> Result<(), String> {
        Ok(())
    }
    fn release(&self) {
        *self.released.lock().unwrap() += 1;
    }
}

/// The Bot's stores, hooks and admission, as each test sets them.
struct Policy {
    authority: Mutex<BotRuntimeEffectiveAuthority>,
    hook: Mutex<McpAppHookVerdict>,
    page: Mutex<Result<Vec<ApprovalRule>, String>>,
    own: Mutex<Vec<BotRule>>,
    /// The tools the server lists now.
    listed: Mutex<Vec<Value>>,
    hooked: Mutex<Vec<(String, String, Value)>>,
    admitted: Mutex<usize>,
    released: Arc<Mutex<usize>>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            authority: Mutex::new(authority()),
            hook: Mutex::new(McpAppHookVerdict::None),
            page: Mutex::new(Ok(Vec::new())),
            own: Mutex::default(),
            listed: Mutex::new(tools()),
            hooked: Mutex::default(),
            admitted: Mutex::default(),
            released: Arc::default(),
        }
    }
}

#[async_trait::async_trait]
impl McpAppBotPorts for Policy {
    async fn admit(&self, bot_id: &str) -> Result<Arc<dyn BotAdmission>, String> {
        assert_eq!(bot_id, BOT);
        *self.admitted.lock().unwrap() += 1;
        let authority = self.authority.lock().unwrap().clone();
        Ok(Arc::new(Admission { authority, released: Arc::clone(&self.released) }))
    }

    async fn pre_tool_use(&self, call: McpAppHookCall<'_>) -> McpAppHookVerdict {
        assert_eq!(call.bot_id, BOT);
        self.hooked.lock().unwrap().push((call.folder.to_owned(), call.tool_name.to_owned(), call.args.clone()));
        self.hook.lock().unwrap().clone()
    }

    fn approval_rules(&self) -> Result<Vec<ApprovalRule>, String> {
        self.page.lock().unwrap().clone()
    }

    fn bot_rules(&self, bot_id: &str) -> Result<Vec<BotRule>, String> {
        assert_eq!(bot_id, BOT);
        Ok(self.own.lock().unwrap().clone())
    }
}

fn server(id: &str, name: &str) -> McpServer {
    McpServer { id: id.to_owned(), name: name.to_owned(), enabled: true, ..McpServer::default() }
}

struct Host {
    ports: Arc<Policy>,
    policy: McpAppBotPolicy,
    called: Arc<Mutex<Vec<String>>>,
    reads: Reads,
}

#[async_trait::async_trait]
impl McpAppRequestHost for Host {
    fn servers(&self) -> Vec<McpServer> {
        vec![server("server-a", "Weather"), server("server-b", "Mail")]
    }

    async fn admit_chat(&self, _chat_id: &str, server_id: &str) -> Result<(), String> {
        self.policy.admit(BOT, server_id).await
    }

    async fn tool_facts(&self, call: &McpAppToolCall) -> Result<McpAppToolFacts, String> {
        self.policy.tool_facts(BOT, call).await
    }

    async fn connect(&self, _server: &McpServer) -> Result<Box<dyn McpAppServerPort>, String> {
        let listed = self.ports.listed.lock().unwrap().clone();
        Ok(Box::new(Port { listed, called: Arc::clone(&self.called), reads: Arc::clone(&self.reads) }))
    }
}

struct Port {
    listed: Vec<Value>,
    called: Arc<Mutex<Vec<String>>>,
    reads: Reads,
}

#[async_trait::async_trait]
impl McpAppServerPort for Port {
    fn tool(&self, name: &str) -> Option<aiden_json::Value> {
        self.listed.iter().find(|tool| tool["name"] == name).cloned().map(aiden_json::Value::from)
    }
    fn agent_tool_name(&self, name: &str) -> String {
        format!("weather__{name}")
    }
    async fn call(&self, name: &str, _arguments: aiden_json::Value) -> Result<aiden_json::Value, String> {
        self.called.lock().unwrap().push(name.to_owned());
        Ok(json!({ "content": [{ "type": "text", "text": format!("{name} done") }] }).into())
    }
    async fn read(&self, uri: &str) -> Result<aiden_json::Value, String> {
        self.reads.lock().unwrap().push(uri.to_owned());
        Ok(document("<p>Later</p>", &["https://api.example.com"]).into())
    }
}

fn app(server_id: &str, call: &str, html: Option<&str>) -> McpAppAddInput {
    McpAppAddInput {
        generation_id: "bot-turn-1".to_owned(),
        tool_call_id: call.to_owned(),
        server_id: server_id.to_owned(),
        server_name: "Weather".to_owned(),
        resource_uri: URI.to_owned(),
        tool: info("get_forecast"),
        tool_input: Map::new(),
        tool_result: Map::from_iter([("content".to_owned(), json!([]))]),
        csp: McpAppCsp::default(),
        prefers_border: None,
        html: html.map(str::to_owned),
        unattended: html.is_none(),
    }
}

struct Requests {
    requests: McpAppRequests,
    ports: Arc<Policy>,
    store: Arc<McpAppStore>,
    app: String,
    called: Arc<Mutex<Vec<String>>>,
    reads: Reads,
    _dir: tempfile::TempDir,
}

fn requests(set: impl FnOnce(&Policy)) -> Requests {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(McpAppStore::at(dir.path()));
    let app = store.add(CHAT, app("server-a", "call-1", Some("<p>Sunny</p>"))).unwrap().id;
    let ports = Arc::new(Policy::default());
    set(&ports);
    let called: Arc<Mutex<Vec<String>>> = Arc::default();
    let reads = Reads::default();
    let host = Host {
        policy: McpAppBotPolicy::new(Arc::clone(&ports) as Arc<dyn McpAppBotPorts>),
        ports: Arc::clone(&ports),
        called: Arc::clone(&called),
        reads: Arc::clone(&reads),
    };
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(1_000));
    let requests = McpAppRequests::new(Arc::clone(&store), Arc::new(host), Arc::new(|_: &str, _| {}), clock);
    Requests { requests, ports, store, app, called, reads, _dir: dir }
}

impl Requests {
    async fn call(&self, name: &str, args: Value) -> Result<McpAppToolCallOutcome, String> {
        self.requests.call_tool(CHAT, &self.app, name.to_owned(), args.as_object().cloned().unwrap()).await
    }

    fn called(&self) -> Vec<String> {
        self.called.lock().unwrap().clone()
    }
}

fn words(text: &str, decision: ApprovalRuleDecision, owner: ApprovalRuleOwner) -> ApprovalRule {
    rule(ApprovalRuleTarget::Text { text: text.to_owned() }, decision, owner)
}

fn rule(target: ApprovalRuleTarget, decision: ApprovalRuleDecision, owner: ApprovalRuleOwner) -> ApprovalRule {
    ApprovalRule {
        id: format!("rule-{decision:?}"),
        target,
        decision,
        owner,
        hand_off: false,
        label: None,
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }
}

fn connector_rule(decision: ApprovalRuleDecision) -> ApprovalRule {
    let target =
        ApprovalRuleTarget::ConnectorTool { server_id: "server-a".to_owned(), tool: "get_forecast".to_owned() };
    rule(target, decision, ApprovalRuleOwner::Mac)
}

/// ts: an app in a Bot's conversation runs a granted read without a card
#[tokio::test]
async fn an_app_in_a_bots_conversation_runs_a_granted_read_without_a_card() {
    let desk = requests(|_| {});
    let outcome = desk.call("get_forecast", json!({})).await.unwrap();
    assert!(matches!(outcome, McpAppToolCallOutcome::Result { .. }), "{outcome:?}");
    assert_eq!(desk.called(), ["get_forecast"]);
}

/// ts: an app's change in a Bot's conversation shows the card to the person
#[tokio::test]
async fn an_apps_change_in_a_bots_conversation_shows_the_card_to_the_person() {
    let desk = requests(|_| {});
    let McpAppToolCallOutcome::Approval { approval } = desk.call("book", json!({ "n": 2 })).await.unwrap() else {
        panic!("expected the card");
    };
    assert!(desk.called().is_empty());
    let ran = desk.requests.confirm_tool(CHAT, &desk.app, &approval.approval_id).await.unwrap();
    assert!(matches!(ran, McpAppToolCallOutcome::Result { .. }), "{ran:?}");
    assert_eq!(desk.called(), ["book"]);
}

/// ts: a hook's Ask or a rules page Ask makes even a Bot's read show the card; a hook's Allow does not skip it for a change
#[tokio::test]
async fn a_hooks_ask_or_a_rules_page_ask_makes_even_a_bots_read_show_the_card() {
    let hook = requests(|ports| *ports.hook.lock().unwrap() = McpAppHookVerdict::Ask);
    let page = requests(|ports| *ports.page.lock().unwrap() = Ok(vec![connector_rule(ApprovalRuleDecision::Ask)]));
    for desk in [hook, page] {
        let outcome = desk.call("get_forecast", json!({})).await.unwrap();
        assert!(matches!(outcome, McpAppToolCallOutcome::Approval { .. }), "{outcome:?}");
        assert!(desk.called().is_empty());
    }
    let allowed = requests(|ports| *ports.hook.lock().unwrap() = McpAppHookVerdict::Allow);
    let outcome = allowed.call("book", json!({})).await.unwrap();
    assert!(matches!(outcome, McpAppToolCallOutcome::Approval { .. }), "{outcome:?}");
}

/// ts: Block stays blocked in a Bot's conversation: a hook's deny, a Block rule, a Block in words
#[tokio::test]
async fn block_stays_blocked_in_a_bots_conversation() {
    let deny = McpAppHookVerdict::Block { reason: "Blocked by hook guard.".to_owned() };
    let hook = requests(|ports| *ports.hook.lock().unwrap() = deny);
    let page = requests(|ports| *ports.page.lock().unwrap() = Ok(vec![connector_rule(ApprovalRuleDecision::Block)]));
    let bot = ApprovalRuleOwner::Bot { bot_id: BOT.to_owned() };
    let text = requests(|ports| {
        *ports.page.lock().unwrap() = Ok(vec![words("book a table", ApprovalRuleDecision::Block, bot)]);
    });
    for (desk, name, reason) in
        [(hook, "get_forecast", "guard"), (page, "get_forecast", "Block rule"), (text, "book", "Block rule")]
    {
        match desk.call(name, json!({})).await.unwrap() {
            McpAppToolCallOutcome::Refused { notice } => assert!(notice.contains(reason), "{notice}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(desk.called().is_empty());
    }
}

fn hand_off() -> BotRule {
    BotRule {
        id: "custom.notes".to_owned(),
        action_class: None,
        text: Some("send a note".to_owned()),
        behavior: BotRuleBehavior::HandOff,
        locked: false,
    }
}

/// ts: a change the Bot's rules hand off to the person is refused, not carded
#[tokio::test]
async fn a_change_the_bots_rules_hand_off_to_the_person_is_refused_not_carded() {
    let desk = requests(|ports| *ports.own.lock().unwrap() = vec![hand_off()]);
    match desk.call("send_note", json!({ "text": "hi" })).await.unwrap() {
        McpAppToolCallOutcome::Refused { notice } => assert!(notice.contains("leave this to you"), "{notice}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(desk.called().is_empty());
}

/// ts: an app reaches only servers and tools the Bot is allowed to use
#[tokio::test]
async fn an_app_reaches_only_servers_and_tools_the_bot_is_allowed_to_use() {
    let desk = requests(|_| {});
    // An app whose server the Bot may not use can't open or call at all.
    let other = desk.store.add(CHAT, app("server-b", "call-2", Some("<p>Mail</p>"))).unwrap().id;
    let refusal = desk.requests.call_tool(CHAT, &other, "get_forecast".to_owned(), Map::new()).await.unwrap_err();
    assert_eq!(refusal, "This Bot isn't allowed to use this app's server.");
    assert_eq!(desk.requests.open(CHAT, &other).await.unwrap_err(), refusal);
    // A tool the server offers but the Bot's grant does not list.
    desk.ports.authority.lock().unwrap().connections[0].tools.clear();
    let refusal = desk.call("get_forecast", json!({})).await.unwrap_err();
    assert_eq!(refusal, "This Bot isn't allowed to use that tool.");
    assert!(desk.called().is_empty());
}

/// ts: a tool whose schema drifted from the Bot's grant is refused, as the Bot's own call would be
#[tokio::test]
async fn a_tool_whose_schema_drifted_from_the_bots_grant_is_refused() {
    let changed = "That tool changed since this Bot was given it. Review the Bot's access first.";
    let desk = requests(|ports| {
        ports.listed.lock().unwrap()[1]["inputSchema"]["properties"]["n"]["type"] = json!("string");
    });
    assert_eq!(desk.call("book", json!({ "n": "2" })).await.unwrap_err(), changed);
    // An effect that drifted (a read now declared a change) is refused too.
    let effect = requests(|ports| ports.listed.lock().unwrap()[0]["annotations"]["readOnlyHint"] = json!(false));
    assert_eq!(effect.call("get_forecast", json!({})).await.unwrap_err(), changed);
    assert!(desk.called().is_empty() && effect.called().is_empty());
}

/// ts: an unattended Bot app's document is read from its server only when the person opens it
#[tokio::test]
async fn an_unattended_bot_apps_document_is_read_from_its_server_only_when_the_person_opens_it() {
    let desk = requests(|_| {});
    let id = desk.store.add(CHAT, app("server-a", "call-9", None)).unwrap().id;
    assert!(desk.reads.lock().unwrap().is_empty());
    let (_, view) = desk.requests.open(CHAT, &id).await.unwrap();
    assert_eq!(*desk.reads.lock().unwrap(), [URI]);
    assert_eq!(view.csp.connect_domains, ["https://api.example.com"]);
    assert_eq!(desk.store.get(CHAT, &id).unwrap().html.as_deref(), Some("<p>Later</p>"));
    // Kept: a second open does not ask the server again.
    desk.requests.open(CHAT, &id).await.unwrap();
    assert_eq!(*desk.reads.lock().unwrap(), [URI]);
}

/// ts: the Bot's app policy reads its hooks, rules page and own rules under a fresh admission each call
#[tokio::test]
async fn the_bots_app_policy_reads_its_hooks_rules_page_and_own_rules_under_a_fresh_admission_each_call() {
    let ports = Arc::new(Policy::default());
    let policy = McpAppBotPolicy::new(Arc::clone(&ports) as Arc<dyn McpAppBotPorts>);
    let facts = |name: &'static str, args: Value| {
        let policy = policy.clone();
        async move {
            policy
                .tool_facts(
                    BOT,
                    &McpAppToolCall {
                        chat_id: CHAT.to_owned(),
                        server_id: "server-a".to_owned(),
                        remote_name: name.to_owned(),
                        agent_tool_name: format!("weather__{name}"),
                        tool: tool(name).into(),
                        args: args.into(),
                    },
                )
                .await
        }
    };
    let two = || json!({ "n": 2 });
    let ruled = |facts: McpAppToolFacts| facts.bot.unwrap().ruled;

    // A plain read: nothing asks, and the Bot's hooks ran in its folder.
    let read = facts("get_forecast", two()).await.unwrap();
    assert_eq!(read.hook, McpAppHookVerdict::None);
    assert_eq!(read.page_rule, None);
    assert_eq!(read.bot, Some(McpAppBotFacts { mutating: false, ruled: McpAppBotRuled::Allowed, label: None }));
    assert_eq!(read.permission, GateAccess::Full);
    assert_eq!(read.workspace_id.as_deref(), Some("bot-home"));
    let expected = ("/bots/bot-1".to_owned(), "weather__get_forecast".to_owned(), two());
    assert_eq!(*ports.hooked.lock().unwrap(), [expected]);

    // Settings → Approvals: a site rule matches a tool call's url argument.
    let set_page = |rules: Vec<ApprovalRule>| *ports.page.lock().unwrap() = Ok(rules);
    let site = ApprovalRuleTarget::Site { host: "blocked.example".to_owned() };
    set_page(vec![rule(site, ApprovalRuleDecision::Block, ApprovalRuleOwner::Mac)]);
    let url = json!({ "url": "https://blocked.example/account" });
    assert_eq!(facts("get_forecast", url).await.unwrap().page_rule, Some(PageRule::Block));
    assert_eq!(facts("get_forecast", two()).await.unwrap().page_rule, None);

    // A rule for this connector tool, and Block words.
    set_page(vec![
        connector_rule(ApprovalRuleDecision::Block),
        words("book a table", ApprovalRuleDecision::Block, ApprovalRuleOwner::Mac),
    ]);
    assert_eq!(facts("get_forecast", two()).await.unwrap().page_rule, Some(PageRule::Block));
    assert_eq!(ruled(facts("book", two()).await.unwrap()), McpAppBotRuled::Block);

    // The Bot's own rules: "Do it myself" hands the change to the person.
    *ports.own.lock().unwrap() = vec![hand_off()];
    assert_eq!(ruled(facts("send_note", two()).await.unwrap()), McpAppBotRuled::HandOff);

    // A rules book that can't be read asks, without the raw parse error.
    *ports.page.lock().unwrap() = Err("rules file does not parse".to_owned());
    assert_eq!(facts("get_forecast", two()).await.unwrap().page_rule, Some(PageRule::Unreadable));
    assert_eq!(facts("book", two()).await.unwrap().page_rule, Some(PageRule::Unreadable));

    // Every request is admitted afresh: access taken away meanwhile refuses the next.
    let before = *ports.admitted.lock().unwrap();
    let both = vec!["server-a".to_owned(), "server-b".to_owned()];
    assert_eq!(policy.allowed_servers(BOT, both.clone()).await.unwrap(), HashSet::from(["server-a".to_owned()]));
    policy.admit(BOT, "server-a").await.unwrap();
    ports.authority.lock().unwrap().connections.clear();
    let refusal = "This Bot isn't allowed to use this app's server.";
    assert_eq!(policy.admit(BOT, "server-a").await.unwrap_err(), refusal);
    assert_eq!(facts("get_forecast", two()).await.unwrap_err(), refusal);
    assert!(policy.allowed_servers(BOT, both).await.unwrap().is_empty());
    assert_eq!(*ports.admitted.lock().unwrap() - before, 5);
    assert_eq!(ports.admitted.lock().unwrap().clone(), ports.released.lock().unwrap().clone());
}

/// ts: deleting a Bot removes its conversation's apps, and a late app can't land after
#[test]
fn deleting_a_bot_removes_its_conversations_apps_and_a_late_app_cant_land_after() {
    let kept = requests(|_| {});
    kept.store.delete_chat(CHAT).unwrap();
    assert_eq!(kept.store.index(CHAT).unwrap(), Vec::new());
    assert!(kept.store.get(CHAT, &kept.app).is_err());
    assert!(kept.store.add(CHAT, app("server-a", "late", Some("<p>Late</p>"))).is_err());
}

/// ts: the sweep after a crash removes a deleted Bot's apps and keeps a live Bot's and chats'
#[test]
fn the_sweep_after_a_crash_removes_a_deleted_bots_apps_and_keeps_a_live_bots_and_chats() {
    let dir = tempfile::tempdir().unwrap();
    let store = McpAppStore::at(dir.path());
    let owners = [mcp_app_bot_chat_id("gone"), mcp_app_bot_chat_id("kept"), "chat-1".to_owned()];
    for owner in &owners {
        store.add(owner, app("server-a", "c", Some("<p>x</p>"))).unwrap();
    }
    let removed = store.sweep(|owner| mcp_app_owner_exists(owner, |chat| chat == "chat-1", |bot| bot == "kept"));
    assert_eq!(removed, 1);
    assert_eq!(owners.each_ref().map(|owner| store.index(owner).unwrap().len()), [0, 1, 1]);
}
