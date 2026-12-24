//! port-of: main/services/mcp-apps-server-port.test.ts
//!
//! What a connector's MCP Apps need from the manager, over the production client and transport:
//! Aiden says it can show apps, a finished call that declared one is kept for the chat, and an
//! app's own requests reach the same server.

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_mcp::apps::ledger::{mcp_app_capture_token, take_mcp_app_call};
use aiden_shared::mcp_apps::{MCP_APP_EXTENSION_ID, MCP_APP_MIME_TYPE};

use super::*;

const TOOLS: &str = r#"{"tools":[
    {"name":"forecast","title":"Forecast","inputSchema":{"type":"object","properties":{}},"_meta":{"ui":{"resourceUri":"ui://weather/forecast"}}},
    {"name":"lookup","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}},
    {"name":"refresh","inputSchema":{"type":"object","properties":{}},"_meta":{"ui":{"visibility":["app"]}}}]}"#;

/// The Weather service; it keeps every request it got.
struct Weather(Mutex<Vec<(String, Value)>>);

impl Weather {
    fn seen(&self, method: &str) -> Vec<Value> {
        let seen = self.0.lock().unwrap();
        seen.iter().filter(|(name, _)| name == method).map(|(_, params)| params.clone()).collect()
    }
}

impl McpFetch for Weather {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async move {
            if request.method != "POST" {
                return Ok(FakeService::empty(if request.method == "DELETE" { 200 } else { 405 }));
            }
            let body = request.body.as_deref().map(String::from_utf8_lossy).unwrap_or_default();
            let message = aiden_json::parse(&body).unwrap();
            let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
            let Some(id) = message.get("id").cloned() else { return Ok(FakeService::empty(202)) };
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            self.0.lock().unwrap().push((method.clone(), params));
            let result = match method.as_str() {
                "initialize" => r#"{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{}},"serverInfo":{"name":"weather","version":"1"}}"#.to_owned(),
                "tools/list" => TOOLS.to_owned(),
                "tools/call" => r#"{"content":[{"type":"text","text":"Sunny"}],"structuredContent":{"temp":21},"_meta":{"seed":7}}"#.to_owned(),
                "resources/read" => format!(
                    r#"{{"contents":[{{"uri":"ui://weather/forecast","mimeType":"{MCP_APP_MIME_TYPE}","text":"<p>Sunny</p>"}}]}}"#
                ),
                _ => "{}".to_owned(),
            };
            Ok(FakeService::reply(id, aiden_json::parse(&result).unwrap()))
        })
    }
}

fn desktop(servers: Arc<Mutex<Vec<McpServer>>>, apps: bool) -> (Arc<Weather>, Arc<McpManager>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(Weather(Mutex::default()));
    let manager = McpManager::new(
        Arc::new(move || servers.lock().unwrap().clone()),
        dir.path().join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        Arc::new(aiden_core::SystemClock::default()),
    );
    let manager = Arc::new(if apps { manager.with_connector_apps() } else { manager });
    manager.install_http_fetch(service.clone());
    (service, manager, dir)
}

fn call(mcp: &McpManager, name: &str) -> aiden_agent_core::AgentToolResult {
    let turn = mcp.turn_tools(None, None, false);
    let tool = turn.tools.iter().find(|tool| tool.name() == name).expect("the turn is offered the tool").clone();
    let mut args = Object::new();
    args.insert("city", Value::from("Paris"));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(tool.execute("raw-1", args, CancelSignal::default(), ToolUpdates::default())).unwrap()
}

/// `createMcpClient(…, { apps: true })`, and only where Aiden shows apps: a server that hears it
/// may answer with an app instead of text.
#[test]
fn aiden_advertises_the_mcp_apps_extension_only_where_it_shows_apps() {
    for apps in [true, false] {
        let (service, mcp, _dir) = desktop(Arc::new(Mutex::new(vec![server()])), apps);
        mcp.turn_tools(None, None, false);
        let hello = serde_json::Value::from(&service.seen("initialize")[0]);
        let offered = &hello["capabilities"]["extensions"][MCP_APP_EXTENSION_ID];
        let expected =
            if apps { serde_json::json!({ "mimeTypes": [MCP_APP_MIME_TYPE] }) } else { serde_json::Value::Null };
        assert_eq!(*offered, expected, "apps: {apps}");
        mcp.disconnect(SERVER_ID);
    }
}

/// A finished call whose tool declared an app names a capture of its raw answer; the model's result
/// is unchanged, and another tool's result names none.
#[test]
fn a_finished_call_that_declared_an_app_names_a_capture_of_its_raw_answer() {
    let (service, mcp, _dir) = desktop(Arc::new(Mutex::new(vec![server()])), true);
    let plain = call(&mcp, "remote__lookup");
    assert_eq!(mcp_app_capture_token(plain.details.as_ref().map(serde_json::Value::from).as_ref()), None);

    let shown = call(&mcp, "remote__forecast");
    let details = shown.details.as_ref().map(serde_json::Value::from);
    let token = mcp_app_capture_token(details.as_ref()).expect("the result names its capture");
    let capture = take_mcp_app_call(&token).expect("kept for the chat");
    assert_eq!((capture.server_id.as_str(), capture.server_name.as_str()), (SERVER_ID, "Remote"));
    assert_eq!(capture.resource_uri, "ui://weather/forecast");
    assert_eq!(capture.tool.title.as_deref(), Some("Forecast"));
    assert_eq!(capture.args["city"], "Paris");
    assert_eq!(capture.result["_meta"]["seed"], 7, "what the server answered, before it was shaped for the model");
    assert!(service.seen("resources/read").is_empty(), "read only when the app is presented");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let document = runtime.block_on((capture.read_resource)()).unwrap();
    assert_eq!(document["contents"][0]["text"], "<p>Sunny</p>");
    assert_eq!(service.initializes(), 1, "over the connection that made the call");
    mcp.disconnect(SERVER_ID);
}

impl Weather {
    fn initializes(&self) -> usize {
        self.seen("initialize").len()
    }
}

/// ts: the app server port calls and reads through the live connection, guarded
#[tokio::test(flavor = "multi_thread")]
async fn the_app_server_port_calls_and_reads_through_the_live_connection_guarded() {
    let (service, mcp, _dir) = desktop(Arc::new(Mutex::new(vec![server()])), true);
    let port = mcp.app_server(&server()).await.unwrap();
    assert_eq!(port.agent_tool_name("forecast"), "remote__forecast");
    assert_eq!(port.tool("forecast").and_then(|tool| tool.get("title")).and_then(Value::as_str), Some("Forecast"));
    assert!(port.tool("missing").is_none());
    let answer = port.call("forecast", aiden_json::parse(r#"{"city":"Rome"}"#).unwrap()).await.unwrap();
    assert_eq!(serde_json::Value::from(&answer)["structuredContent"]["temp"], 21);
    let sent = serde_json::Value::from(&service.seen("tools/call")[0]);
    assert_eq!((&sent["name"], &sent["arguments"]["city"]), (&"forecast".into(), &"Rome".into()));
    let read = port.read("ui://weather/forecast").await.unwrap();
    assert_eq!(serde_json::Value::from(&read)["contents"][0]["text"], "<p>Sunny</p>");
    // A second request reuses the connection and its tool listing.
    mcp.app_server(&server()).await.unwrap();
    assert_eq!((service.initializes(), service.seen("tools/list").len()), (1, 1));
}

/// ts: the app server port stops when the request is cancelled or the connector changed
#[tokio::test(flavor = "multi_thread")]
async fn the_app_server_port_stops_once_the_connector_changed_and_needs_an_attended_sign_in() {
    let servers = Arc::new(Mutex::new(vec![server()]));
    let (service, mcp, _dir) = desktop(Arc::clone(&servers), true);
    let port = mcp.app_server(&server()).await.unwrap();
    mcp.disconnect(SERVER_ID);
    assert!(port.call("forecast", Value::Object(Object::new())).await.is_err());
    assert!(port.read("ui://weather/forecast").await.is_err());
    assert!(service.seen("tools/call").is_empty() && service.seen("resources/read").is_empty());

    let signed_in = McpServer { auth_provider: Some("chatgpt".to_owned()), ..server() };
    let refused = mcp.app_server(&signed_in).await.err().unwrap();
    assert_eq!(refused, "This connector's apps can't reach their server from Aiden yet.");
}

/// rust-only: main reads the Bot catalog's tools off the raw listing (mcp.ts:841) and tags a turn's
/// tools with the same entries (mcp.ts:1546), so a Bot's grant names an app's own tools too and
/// both sides agree on what the server says a tool does.
#[test]
fn a_bots_catalog_lists_an_apps_own_tools_and_what_the_server_says_about_each() {
    let servers = Arc::new(Mutex::new(vec![server()]));
    let (_service, mcp, _dir) = desktop(Arc::clone(&servers), true);
    let listed = mcp.inspect_tools_for_bot_catalog(SERVER_ID).expect("the server lists");
    let names: Vec<&str> = listed.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["forecast", "lookup", "refresh"]);
    let turn = mcp.turn_tools(None, None, false);
    let offered: Vec<_> = turn.metadata.iter().filter_map(|tool| tool.descriptor.clone()).collect();
    assert_eq!(offered, listed[..2], "the model is offered the same entries, without the app's own tool");
    assert_eq!(offered[1].annotations, Some(aiden_json::json!({ "readOnlyHint": true })));

    servers.lock().unwrap()[0].enabled = false;
    assert!(mcp.inspect_tools_for_bot_catalog(SERVER_ID).is_err(), "a server switched off has nothing to grant");
}
