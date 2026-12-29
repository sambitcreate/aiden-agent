//! port-of: renderer/lib/mcp-app-host.test.ts
//!
//! The TS test "teardown waits for the app's answer, then the session goes quiet" has no
//! counterpart: `McpAppFrame` never calls `teardown()`, so no session here can be asked to.

use aiden_feature_transcript::mcp_app_host::{McpAppHost, McpAppHostEffect, error_code};
use aiden_shared::mcp_apps::{JsonRpcId, MCP_APP_PROTOCOL_VERSION, limits};
use serde_json::{Map, Value, json};

use crate::mcp_app_frame::{entry, view_of};

struct Session {
    host: McpAppHost,
    theme: &'static str,
    clock: f64,
}

impl Session {
    fn new() -> Self {
        Self { host: McpAppHost::new(&view_of(&entry()), "1.2.3"), theme: "light", clock: 0.0 }
    }

    fn context(theme: &str) -> Map<String, Value> {
        json!({ "theme": theme, "displayMode": "inline" }).as_object().cloned().expect("object")
    }

    fn receive(&mut self, message: Value) -> Vec<McpAppHostEffect> {
        let theme = self.theme;
        self.host.receive(&message, &|| Self::context(theme), self.clock)
    }

    fn request(&mut self, id: usize, method: &str, params: Value) -> Vec<McpAppHostEffect> {
        self.receive(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
    }

    /// The one message posted back for a request.
    fn answer(&mut self, id: usize, method: &str, params: Value) -> Value {
        post(&self.request(id, method, params))
    }

    fn initialize(&mut self) -> Value {
        let modes = json!({ "appCapabilities": { "availableDisplayModes": ["inline", "fullscreen"] } });
        let reply = self.answer(0, "ui/initialize", modes);
        self.receive(json!({ "jsonrpc": "2.0", "method": "ui/notifications/initialized" }));
        reply
    }
}

fn post(effects: &[McpAppHostEffect]) -> Value {
    match effects {
        [McpAppHostEffect::Post(message)] => message.clone(),
        other => panic!("one posted message: {other:?}"),
    }
}

fn id(n: usize) -> JsonRpcId {
    serde_json::from_value(json!(n)).expect("id")
}

/// ts: nothing but the handshake is answered before ui/initialize
#[test]
fn nothing_but_the_handshake_is_answered_before_ui_initialize() {
    let mut session = Session::new();
    let reply = session.answer(1, "tools/call", json!({ "name": "book", "arguments": {} }));
    assert_eq!(reply["error"]["code"], error_code::INVALID_REQUEST);
    assert_eq!(session.answer(2, "ping", json!({}))["result"], json!({}));
}

/// ts: the handshake reports Aiden's capabilities, then sends input and result once
#[test]
fn the_handshake_reports_aidens_capabilities_then_sends_input_and_result_once() {
    let mut session = Session::new();
    let reply = session.answer(0, "ui/initialize", json!({}));
    assert_eq!(reply["result"]["protocolVersion"], MCP_APP_PROTOCOL_VERSION);
    let sandbox = json!({
        "csp": { "connectDomains": ["https://api.example.com"], "resourceDomains": [] }, "permissions": {},
    });
    assert_eq!(reply["result"]["hostCapabilities"]["sandbox"], sandbox);
    let initialized = json!({ "jsonrpc": "2.0", "method": "ui/notifications/initialized" });
    let sent = session.receive(initialized.clone());
    let sent: Vec<Value> = sent.iter().map(|effect| post(std::slice::from_ref(effect))).collect();
    let methods: Vec<&Value> = sent.iter().map(|m| &m["method"]).collect();
    assert_eq!(methods, ["ui/notifications/tool-input", "ui/notifications/tool-result"]);
    assert_eq!(sent[0]["params"], json!({ "arguments": { "city": "Paris" } }));
    // A second initialized notification does not replay them.
    assert_eq!(session.receive(initialized), []);
}

/// ts: requests reach Aiden only through checked parameters
#[test]
fn requests_reach_aiden_only_through_checked_parameters() {
    let mut session = Session::new();
    session.initialize();
    let invalid = json!(error_code::INVALID_PARAMS);
    assert_eq!(session.answer(1, "tools/call", json!({ "name": "", "arguments": {} }))["error"]["code"], invalid);
    let call = session.request(2, "tools/call", json!({ "name": "book", "arguments": { "n": 1 } }));
    assert!(matches!(&call[..], [McpAppHostEffect::CallTool { name, .. }] if name == "book"), "{call:?}");
    assert_eq!(post(&[session.host.settle(&id(2), Ok(json!({ "content": [] })))])["result"], json!({ "content": [] }));
    assert_eq!(session.answer(3, "ui/open-link", json!({ "url": "javascript:alert(1)" }))["error"]["code"], invalid);
    let link = session.request(4, "ui/open-link", json!({ "url": "https://example.com/" }));
    assert_eq!(link, [McpAppHostEffect::OpenLink { rpc_id: id(4), url: "https://example.com/".to_owned() }]);
    let message = json!({ "role": "assistant", "content": [{ "type": "text", "text": "x" }] });
    assert_eq!(session.answer(5, "ui/message", message)["error"]["code"], invalid);
    let unknown = session.answer(6, "sampling/createMessage", json!({}));
    assert_eq!(unknown["error"]["code"], error_code::METHOD_NOT_FOUND);
}

/// ts: a refused effect answers the app with an error, not silence
#[test]
fn a_refused_effect_answers_the_app_with_an_error_not_silence() {
    let mut session = Session::new();
    session.initialize();
    session.request(1, "tools/call", json!({ "name": "book", "arguments": {} }));
    let reply = post(&[session.host.settle(&id(1), Err("The person declined.".to_owned()))]);
    assert_eq!(reply["error"], json!({ "code": error_code::REFUSED, "message": "The person declined." }));
}

/// ts: requests in flight are capped
#[test]
fn requests_in_flight_are_capped() {
    let mut session = Session::new();
    session.initialize();
    for n in 1..=limits::PENDING_REQUESTS {
        let sent = session.request(n, "tools/call", json!({ "name": "slow" }));
        assert!(matches!(sent[..], [McpAppHostEffect::CallTool { .. }]));
    }
    let last = session.answer(limits::PENDING_REQUESTS + 1, "tools/call", json!({ "name": "slow" }));
    assert_eq!(last["error"]["message"], "Too many requests in flight.");
}

/// ts: tool calls are rate limited per app over a sliding window
#[test]
fn tool_calls_are_rate_limited_per_app_over_a_sliding_window() {
    let mut session = Session::new();
    session.initialize();
    let look = json!({ "name": "look", "arguments": {} });
    for n in 1..=limits::TOOL_CALLS {
        assert!(matches!(session.request(n, "tools/call", look.clone())[..], [McpAppHostEffect::CallTool { .. }]));
        session.host.settle(&id(n), Ok(json!({})));
    }
    assert_eq!(session.answer(100, "tools/call", look.clone())["error"]["code"], error_code::REFUSED);
    session.clock += limits::TOOL_CALL_WINDOW_MS as f64;
    assert!(matches!(session.request(101, "tools/call", look)[..], [McpAppHostEffect::CallTool { .. }]));
}

/// ts: model context updates are rate limited and collapse into the latest write
#[test]
fn model_context_updates_are_rate_limited_and_collapse_into_the_latest_write() {
    let update = "ui/update-model-context";
    let write = |effects: &[McpAppHostEffect]| match effects.last() {
        Some(McpAppHostEffect::UpdateModelContext { rpc_ids, params }) => (rpc_ids.clone(), params["text"].clone()),
        other => panic!("a write: {other:?}"),
    };
    let mut session = Session::new();
    session.initialize();
    let first = session.request(1, update, json!({ "text": "v1" }));
    assert_eq!(write(&first), (vec![id(1)], json!("v1")));
    for n in 2..=4 {
        assert_eq!(session.request(n, update, json!({ "text": format!("v{n}") })), []);
    }
    // v2 and v3 are superseded by v4 and never written, yet all three are answered.
    let next = session.host.settle_model_context(&[id(1)], Ok(()));
    let (ids, text) = write(&next);
    assert_eq!((ids.as_slice(), text), ([id(2), id(3), id(4)].as_slice(), json!("v4")));
    assert_eq!(session.host.settle_model_context(&ids, Ok(())).len(), 3);

    for n in 5..=limits::TOOL_CALLS {
        session.request(n, update, json!({ "text": "x" }));
        session.host.settle_model_context(&[id(n)], Ok(()));
    }
    assert_eq!(session.answer(99, update, json!({}))["error"]["code"], error_code::REFUSED);
    session.clock += limits::TOOL_CALL_WINDOW_MS as f64;
    assert!(matches!(session.request(100, update, json!({}))[..], [McpAppHostEffect::UpdateModelContext { .. }]));
}

/// ts: display modes outside what the app declared are answered with the current mode
#[test]
fn display_modes_outside_what_the_app_declared_are_answered_with_the_current_mode() {
    let mut session = Session::new();
    session.initialize();
    let current = json!({ "mode": "inline" });
    assert_eq!(session.answer(1, "ui/request-display-mode", json!({ "mode": "pip" }))["result"], current);
    let full = session.request(2, "ui/request-display-mode", json!({ "mode": "fullscreen" }));
    assert_eq!(full, [McpAppHostEffect::RequestDisplayMode { rpc_id: id(2), mode: "fullscreen".to_owned() }]);
}

/// ts: host context sends only what changed; size and teardown requests reach the frame
#[test]
fn host_context_sends_only_what_changed_size_and_teardown_requests_reach_the_frame() {
    let mut session = Session::new();
    session.initialize();
    let change = session.host.update_host_context(Session::context("dark")).expect("a change");
    assert_eq!(post(&[change])["params"], json!({ "theme": "dark" }));
    assert_eq!(session.host.update_host_context(Session::context("dark")), None);
    let size = json!({ "jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": { "height": 500 } });
    assert_eq!(session.receive(size), [McpAppHostEffect::Height(500.0)]);
    let teardown = json!({ "jsonrpc": "2.0", "method": "ui/notifications/request-teardown" });
    assert_eq!(session.receive(teardown), [McpAppHostEffect::RequestTeardown]);
}
