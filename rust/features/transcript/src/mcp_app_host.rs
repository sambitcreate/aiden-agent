//! The MCP Apps host bridge: one app frame's JSON-RPC session (`renderer/lib/mcp-app-host.ts`).
//!
//! The caller has already checked that a message came from this frame's own page; everything else
//! (shape, method, parameters, how many requests are in flight) is checked here. What an app asks
//! for comes back as a [`McpAppHostEffect`] that `mcp_app_frame` gates with Aiden's own UI.
//!
//! - Until the handshake (`ui/initialize`, then `ui/notifications/initialized`) only those two and
//!   `ping` are answered. The tool's input and result go out together once it is complete.
//! - At most 16 requests in flight, 20 `tools/call` and 20 `ui/update-model-context` in any 10 s.
//! - Model context writes go one at a time; updates sent meanwhile collapse into the latest, which
//!   settles them all.

use std::collections::VecDeque;

use aiden_shared::mcp_apps::{
    JsonRpcId, MCP_APP_HOST_DISPLAY_MODES, MCP_APP_PROTOCOL_VERSION, McpAppInbound, McpAppViewV1, limits,
    parse_mcp_app_display_mode, parse_mcp_app_message, parse_mcp_app_open_link, parse_mcp_app_resource_read,
    parse_mcp_app_tool_call, parse_mcp_app_user_message,
};
use serde_json::{Map, Value, json};

/// The JSON-RPC error codes the host answers with (`MCP_APP_ERROR`).
pub mod error_code {
    /// Invalid Request.
    pub const INVALID_REQUEST: i32 = -32600;
    /// Method not found.
    pub const METHOD_NOT_FOUND: i32 = -32601;
    /// Invalid params.
    pub const INVALID_PARAMS: i32 = -32602;
    /// Refused by Aiden or the person.
    pub const REFUSED: i32 = -32000;
}

/// What the session wants done, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum McpAppHostEffect {
    /// Post a JSON-RPC message to the app.
    Post(Value),
    /// `tools/call`, answered with [`McpAppHost::settle`].
    CallTool { rpc_id: JsonRpcId, name: String, arguments: Map<String, Value> },
    /// `resources/read`, answered with [`McpAppHost::settle`].
    ReadResource { rpc_id: JsonRpcId, uri: String },
    /// `ui/open-link` with a checked https URL.
    OpenLink { rpc_id: JsonRpcId, url: String },
    /// `ui/message` with its plain text.
    SendMessage { rpc_id: JsonRpcId, text: String },
    /// `ui/update-model-context`: one write settling every id, answered with
    /// [`McpAppHost::settle_model_context`].
    UpdateModelContext { rpc_ids: Vec<JsonRpcId>, params: Map<String, Value> },
    /// `ui/request-display-mode` for another mode than the current one.
    RequestDisplayMode { rpc_id: JsonRpcId, mode: String },
    /// `ui/download-file` with its parameters as sent.
    DownloadFile { rpc_id: JsonRpcId, params: Map<String, Value> },
    /// `ui/notifications/size-changed` with a height.
    Height(f64),
    /// `ui/notifications/request-teardown`.
    RequestTeardown,
}

#[derive(Clone, Debug, Default)]
struct SlidingWindow(VecDeque<f64>);

impl SlidingWindow {
    fn admit(&mut self, now_ms: f64) -> bool {
        while self.0.front().is_some_and(|at| now_ms - at >= limits::TOOL_CALL_WINDOW_MS as f64) {
            self.0.pop_front();
        }
        if self.0.len() >= limits::TOOL_CALLS {
            return false;
        }
        self.0.push_back(now_ms);
        true
    }
}

/// One app document's session (`createMcpAppHost`).
#[derive(Clone, Debug)]
pub struct McpAppHost {
    host_version: String,
    tool_input: Map<String, Value>,
    tool_result: Map<String, Value>,
    /// The CSP origins Aiden applied, as `hostCapabilities.sandbox` reports them.
    sandbox_csp: Value,
    initialized: bool,
    in_flight: usize,
    sent_context: Option<Map<String, Value>>,
    app_display_modes: Option<Vec<String>>,
    tool_calls: SlidingWindow,
    context_updates: SlidingWindow,
    context_writing: bool,
    context_next: Option<(Map<String, Value>, Vec<JsonRpcId>)>,
}

fn respond(id: &JsonRpcId, result: Value) -> McpAppHostEffect {
    McpAppHostEffect::Post(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn fail(id: &JsonRpcId, code: i32, message: &str) -> McpAppHostEffect {
    McpAppHostEffect::Post(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
}

fn notify(method: &str, params: Value) -> McpAppHostEffect {
    McpAppHostEffect::Post(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
}

impl McpAppHost {
    /// A fresh session for `view`'s document.
    pub fn new(view: &McpAppViewV1, host_version: impl Into<String>) -> Self {
        Self {
            host_version: host_version.into(),
            tool_input: view.tool_input.clone(),
            tool_result: view.tool_result.clone(),
            sandbox_csp: json!({
                "connectDomains": view.csp.connect_domains,
                "resourceDomains": view.csp.resource_domains,
            }),
            initialized: false,
            in_flight: 0,
            sent_context: None,
            app_display_modes: None,
            tool_calls: SlidingWindow::default(),
            context_updates: SlidingWindow::default(),
            context_writing: false,
            context_next: None,
        }
    }

    /// `updateHostContext()`: the fields that changed since the app last heard.
    pub fn update_host_context(&mut self, next: Map<String, Value>) -> Option<McpAppHostEffect> {
        if !self.initialized {
            return None;
        }
        let sent = self.sent_context.as_ref()?;
        let changes: Map<String, Value> = next
            .iter()
            .filter(|(key, value)| sent.get(*key) != Some(value))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.sent_context = Some(next);
        (!changes.is_empty()).then(|| notify("ui/notifications/host-context-changed", Value::Object(changes)))
    }

    /// Answers a request the app made: its result, or an error the app may read as is.
    pub fn settle(&mut self, rpc_id: &JsonRpcId, result: Result<Value, String>) -> McpAppHostEffect {
        self.in_flight = self.in_flight.saturating_sub(1);
        match result {
            Ok(value) => respond(rpc_id, value),
            Err(message) if message.trim().is_empty() => fail(rpc_id, error_code::REFUSED, "Request failed."),
            Err(message) => fail(rpc_id, error_code::REFUSED, &message.chars().take(300).collect::<String>()),
        }
    }

    /// Settles one model context write for every update it carried, then starts the latest one
    /// that arrived meanwhile.
    pub fn settle_model_context(&mut self, rpc_ids: &[JsonRpcId], result: Result<(), String>) -> Vec<McpAppHostEffect> {
        let mut effects: Vec<_> =
            rpc_ids.iter().map(|id| self.settle(id, result.clone().map(|()| json!({})))).collect();
        self.context_writing = false;
        if let Some((params, rpc_ids)) = self.context_next.take() {
            self.context_writing = true;
            effects.push(McpAppHostEffect::UpdateModelContext { rpc_ids, params });
        }
        effects
    }

    /// `receive(data)`: one untrusted message from the app's page. `host_context` reads what
    /// `mcpAppHostContext` gives now.
    pub fn receive(
        &mut self,
        data: &Value,
        host_context: &dyn Fn() -> Map<String, Value>,
        now_ms: f64,
    ) -> Vec<McpAppHostEffect> {
        match parse_mcp_app_message(data) {
            Some(McpAppInbound::Request { id, method, params }) => {
                self.request(id, &method, params, host_context, now_ms).into_iter().collect()
            }
            Some(McpAppInbound::Notification { method, params }) => self.notification(&method, &params, host_context),
            // Aiden asks an app nothing that it waits on.
            Some(McpAppInbound::Response { .. }) | None => Vec::new(),
        }
    }

    fn notification(
        &mut self,
        method: &str,
        params: &Map<String, Value>,
        host_context: &dyn Fn() -> Map<String, Value>,
    ) -> Vec<McpAppHostEffect> {
        match method {
            "ui/notifications/initialized" => {
                if self.initialized || self.sent_context.is_none() {
                    return Vec::new();
                }
                self.initialized = true;
                // The call is complete before an app is ever shown, so input and result go together.
                let mut effects = vec![
                    notify("ui/notifications/tool-input", json!({ "arguments": self.tool_input })),
                    notify("ui/notifications/tool-result", Value::Object(self.tool_result.clone())),
                ];
                effects.extend(self.update_host_context(host_context()));
                effects
            }
            "ui/notifications/size-changed" => {
                params.get("height").and_then(Value::as_f64).map(McpAppHostEffect::Height).into_iter().collect()
            }
            "ui/notifications/request-teardown" => vec![McpAppHostEffect::RequestTeardown],
            // `notifications/message` (logs) and anything unknown are ignored.
            _ => Vec::new(),
        }
    }

    /// `answer(id, run)`: counts a request in flight, or refuses it past the limit.
    fn answer(&mut self, id: JsonRpcId, effect: impl FnOnce(JsonRpcId) -> McpAppHostEffect) -> McpAppHostEffect {
        if self.in_flight >= limits::PENDING_REQUESTS {
            return fail(&id, error_code::REFUSED, "Too many requests in flight.");
        }
        self.in_flight += 1;
        effect(id)
    }

    fn request(
        &mut self,
        id: JsonRpcId,
        method: &str,
        params: Map<String, Value>,
        host_context: &dyn Fn() -> Map<String, Value>,
        now_ms: f64,
    ) -> Option<McpAppHostEffect> {
        // Until the handshake, only the handshake and pings are answered.
        if !self.initialized && method != "ui/initialize" && method != "ping" {
            return Some(fail(&id, error_code::INVALID_REQUEST, "Send ui/initialize first."));
        }
        Some(match method {
            "ui/initialize" => self.initialize(&id, &params, host_context()),
            "ping" => respond(&id, json!({})),
            "tools/call" => {
                let Some((name, arguments)) = parse_mcp_app_tool_call(&params) else {
                    let message = "tools/call needs a tool name and object arguments.";
                    return Some(fail(&id, error_code::INVALID_PARAMS, message));
                };
                if !self.tool_calls.admit(now_ms) {
                    return Some(fail(&id, error_code::REFUSED, "Too many tool calls; wait a moment."));
                }
                self.answer(id, |rpc_id| McpAppHostEffect::CallTool { rpc_id, name, arguments })
            }
            "resources/read" => match parse_mcp_app_resource_read(&params) {
                Some(uri) => self.answer(id, |rpc_id| McpAppHostEffect::ReadResource { rpc_id, uri }),
                None => fail(&id, error_code::INVALID_PARAMS, "resources/read needs a uri."),
            },
            "ui/open-link" => match parse_mcp_app_open_link(&params) {
                Some(url) => self.answer(id, |rpc_id| McpAppHostEffect::OpenLink { rpc_id, url }),
                None => fail(&id, error_code::INVALID_PARAMS, "Only https links can be opened."),
            },
            "ui/message" => match parse_mcp_app_user_message(&params) {
                Some(text) => self.answer(id, |rpc_id| McpAppHostEffect::SendMessage { rpc_id, text }),
                None => {
                    let limit = limits::MESSAGE_CHARS;
                    let message = format!("Only user-role text messages up to {limit} characters are supported.");
                    fail(&id, error_code::INVALID_PARAMS, &message)
                }
            },
            "ui/request-display-mode" => {
                let current = self.display_mode();
                match parse_mcp_app_display_mode(&params) {
                    Some(mode)
                        if mode != current
                            && MCP_APP_HOST_DISPLAY_MODES.contains(&mode.as_str())
                            && self.app_display_modes.as_ref().is_none_or(|modes| modes.contains(&mode)) =>
                    {
                        self.answer(id, |rpc_id| McpAppHostEffect::RequestDisplayMode { rpc_id, mode })
                    }
                    _ => respond(&id, json!({ "mode": current })),
                }
            }
            "ui/update-model-context" => {
                if !self.context_updates.admit(now_ms) {
                    return Some(fail(&id, error_code::REFUSED, "Too many context updates; wait a moment."));
                }
                if self.in_flight < limits::PENDING_REQUESTS && self.context_writing {
                    self.in_flight += 1;
                    let next = self.context_next.get_or_insert_with(Default::default);
                    next.0 = params;
                    next.1.push(id);
                    return None;
                }
                let effect = self.answer(id, |id| McpAppHostEffect::UpdateModelContext { rpc_ids: vec![id], params });
                self.context_writing |= matches!(effect, McpAppHostEffect::UpdateModelContext { .. });
                effect
            }
            "ui/download-file" => self.answer(id, |rpc_id| McpAppHostEffect::DownloadFile { rpc_id, params }),
            _ => {
                let name: String = method.chars().take(64).collect();
                fail(&id, error_code::METHOD_NOT_FOUND, &format!("Method not found: {name}"))
            }
        })
    }

    fn display_mode(&self) -> String {
        let sent = self.sent_context.as_ref().and_then(|context| context.get("displayMode"));
        sent.and_then(Value::as_str).unwrap_or("inline").to_owned()
    }

    fn initialize(
        &mut self,
        id: &JsonRpcId,
        params: &Map<String, Value>,
        context: Map<String, Value>,
    ) -> McpAppHostEffect {
        self.app_display_modes = params
            .get("appCapabilities")
            .and_then(|capabilities| capabilities.get("availableDisplayModes"))
            .and_then(Value::as_array)
            .map(|modes| modes.iter().filter_map(Value::as_str).take(8).map(str::to_owned).collect());
        self.sent_context = Some(context.clone());
        respond(
            id,
            json!({
                "protocolVersion": MCP_APP_PROTOCOL_VERSION,
                "hostInfo": { "name": "aiden-agent", "version": self.host_version },
                "hostCapabilities": {
                    "openLinks": {},
                    "serverTools": {},
                    "serverResources": {},
                    "logging": {},
                    "message": { "text": {} },
                    "updateModelContext": { "text": {}, "structuredContent": {} },
                    "downloadFile": {},
                    // What Aiden applied: declared connect and resource origins, nothing else.
                    "sandbox": { "csp": self.sandbox_csp, "permissions": {} },
                },
                "hostContext": context,
            }),
        )
    }
}
