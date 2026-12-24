//! MCP Apps JSON-RPC 2.0 host bridge (`renderer/lib/mcp-app-host.ts`).
//!
//! One `McpAppHost` manages one mounted app frame's JSON-RPC session:
//! - Handshake: `ui/initialize` replies with `protocolVersion = "2026-01-26"`, `hostCapabilities`,
//!   `hostInfo`, `hostContext`, and immediately sends `ui/notifications/tool-input` and
//!   `ui/notifications/tool-result`.
//! - Rate limiting: max 16 concurrent in-flight requests, max 20 `tools/call` or
//!   `ui/update-model-context` calls per 10-second sliding window.
//! - Coalesced model context writes: at most one in-flight `updateModelContext`, latest pending
//!   update collapses intermediate ones.
//! - Every side effect is returned as a typed [`McpAppHostEffect`] for `mcp_app_frame` to gate
//!   with Aiden's own UI.

use std::collections::{HashMap, VecDeque};

use aiden_shared::mcp_apps::{
    JsonRpcId, MCP_APP_HOST_DISPLAY_MODES, MCP_APP_PROTOCOL_VERSION, McpAppDownloadFile, McpAppInbound, McpAppViewV1,
    clamp_mcp_app_height, limits, parse_mcp_app_display_mode, parse_mcp_app_download, parse_mcp_app_message,
    parse_mcp_app_open_link, parse_mcp_app_resource_read, parse_mcp_app_tool_call, parse_mcp_app_user_message,
};
use serde_json::{Map, Value, json};

/// Standard JSON-RPC 2.0 error codes (`MCP_APP_ERROR`).
pub mod error_code {
    /// Invalid Request.
    pub const INVALID_REQUEST: i32 = -32600;
    /// Method not found.
    pub const METHOD_NOT_FOUND: i32 = -32601;
    /// Invalid params.
    pub const INVALID_PARAMS: i32 = -32602;
    /// Refused by host policy / user.
    pub const REFUSED: i32 = -32000;
}

/// Outbound action emitted by [`McpAppHost`] for the frame/desktop host to execute.
#[derive(Debug, Clone, PartialEq)]
pub enum McpAppHostEffect {
    /// Post a JSON-RPC message back to the sandboxed guest iframe.
    Post(Value),
    /// App requested `tools/call` (checked by Aiden's approval gate).
    CallTool {
        /// JSON-RPC request id to resolve via [`McpAppHost::resolve_request`].
        rpc_id: JsonRpcId,
        /// Remote tool name.
        name: String,
        /// Tool arguments.
        arguments: Map<String, Value>,
    },
    /// App requested `resources/read` against its own server.
    ReadResource {
        /// JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Resource URI.
        uri: String,
    },
    /// App requested `ui/open-link` (https only, gated by Aiden's link opener).
    OpenLink {
        /// JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Validated https URL.
        url: String,
    },
    /// App requested `ui/message` (gated by Aiden's confirmation chip).
    SendMessage {
        /// JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Plain text message.
        text: String,
    },
    /// App requested `ui/update-model-context`.
    UpdateModelContext {
        /// JSON-RPC request ids coalesced into this write.
        rpc_ids: Vec<JsonRpcId>,
        /// Raw params passed to store normalization.
        params: Map<String, Value>,
    },
    /// App requested `ui/request-display-mode` (`"inline"` or `"fullscreen"`).
    RequestDisplayMode {
        /// JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Requested mode.
        mode: String,
    },
    /// App requested `ui/download-file` (gated by Aiden's confirmation chip + save dialog + quarantine).
    DownloadFile {
        /// JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Validated embedded files (<= 4 files, <= 10 MiB total, active extensions suffixed `.txt`).
        files: Vec<McpAppDownloadFile>,
    },
    /// App reported a new rendered height via `ui/notifications/size-changed`.
    SizeChanged {
        /// Clamped height in CSS px (`80..=1600`).
        height: u32,
    },
    /// App requested teardown (or host teardown finished).
    Teardown,
}

#[derive(Clone, Debug, Default)]
struct SlidingWindow {
    times: VecDeque<f64>,
}

impl SlidingWindow {
    fn admit(&mut self, now_ms: f64) -> bool {
        let window = limits::TOOL_CALL_WINDOW_MS as f64;
        while let Some(&front) = self.times.front() {
            if now_ms - front >= window {
                self.times.pop_front();
            } else {
                break;
            }
        }
        if self.times.len() >= limits::TOOL_CALLS {
            return false;
        }
        self.times.push_back(now_ms);
        true
    }
}

/// One mounted MCP App frame's JSON-RPC 2.0 session (`McpAppHost`).
#[derive(Clone, Debug)]
pub struct McpAppHost {
    host_version: String,
    tool_input: Map<String, Value>,
    tool_result: Map<String, Value>,
    initialized: bool,
    disposed: bool,
    in_flight: usize,
    sent_context: Option<Map<String, Value>>,
    tool_window: SlidingWindow,
    context_window: SlidingWindow,
    context_writing: bool,
    context_pending: Option<(Map<String, Value>, Vec<JsonRpcId>)>,
    next_host_id: u64,
    host_requests: HashMap<JsonRpcId, ()>,
}

impl McpAppHost {
    /// Create a fresh host session for `view`.
    pub fn new(view: &McpAppViewV1, host_version: impl Into<String>) -> Self {
        Self {
            host_version: host_version.into(),
            tool_input: view.tool_input.clone(),
            tool_result: view.tool_result.clone(),
            initialized: false,
            disposed: false,
            in_flight: 0,
            sent_context: None,
            tool_window: SlidingWindow::default(),
            context_window: SlidingWindow::default(),
            context_writing: false,
            context_pending: None,
            next_host_id: 0,
            host_requests: HashMap::new(),
        }
    }

    /// True after the app completed `ui/initialize`.
    pub const fn initialized(&self) -> bool {
        self.initialized
    }

    /// Current number of pending client requests in flight.
    pub const fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Mark session disposed (no further posts or effects).
    pub fn dispose(&mut self) {
        self.disposed = true;
        self.host_requests.clear();
        self.context_pending = None;
    }

    /// Send `ui/resource-teardown` to the app if initialized, returning the outbound effect.
    pub fn begin_teardown(&mut self) -> Option<McpAppHostEffect> {
        if self.disposed || !self.initialized {
            self.dispose();
            return None;
        }
        self.next_host_id += 1;
        let id = JsonRpcId::String(format!("aiden-host-{}", self.next_host_id));
        self.host_requests.insert(id.clone(), ());
        Some(McpAppHostEffect::Post(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "ui/resource-teardown",
            "params": {}
        })))
    }

    /// Emit `ui/notifications/host-context-changed` with only the fields that changed since last sent.
    pub fn update_host_context(&mut self, next_context: Map<String, Value>) -> Option<McpAppHostEffect> {
        if self.disposed || !self.initialized {
            return None;
        }
        let mut diff = Map::new();
        for (k, v) in &next_context {
            let changed = self.sent_context.as_ref().and_then(|prev| prev.get(k)) != Some(v);
            if changed {
                diff.insert(k.clone(), v.clone());
            }
        }
        self.sent_context = Some(next_context);
        if diff.is_empty() {
            return None;
        }
        Some(McpAppHostEffect::Post(json!({
            "jsonrpc": "2.0",
            "method": "ui/notifications/host-context-changed",
            "params": Value::Object(diff)
        })))
    }

    /// Resolve a previously emitted client request with a JSON-RPC result or error.
    pub fn resolve_request(
        &mut self,
        rpc_id: JsonRpcId,
        result: Result<Value, (i32, String)>,
    ) -> Option<McpAppHostEffect> {
        if self.in_flight > 0 {
            self.in_flight -= 1;
        }
        if self.disposed {
            return None;
        }
        Some(McpAppHostEffect::Post(match result {
            Ok(value) => json!({ "jsonrpc": "2.0", "id": rpc_id, "result": value }),
            Err((code, message)) => {
                let msg: String = message.chars().take(300).collect();
                json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": code, "message": msg } })
            }
        }))
    }

    /// Finish an in-flight `UpdateModelContext` batch, replying to all coalesced callers and
    /// starting the next queued write if one arrived meanwhile.
    pub fn finish_model_context_write(
        &mut self,
        rpc_ids: Vec<JsonRpcId>,
        result: Result<(), String>,
    ) -> Vec<McpAppHostEffect> {
        self.context_writing = false;
        let mut effects = Vec::new();
        for id in rpc_ids {
            let reply = match &result {
                Ok(()) => Ok(json!({})),
                Err(msg) => Err((error_code::REFUSED, msg.clone())),
            };
            if let Some(eff) = self.resolve_request(id, reply) {
                effects.push(eff);
            }
        }
        if !self.disposed
            && let Some((params, next_ids)) = self.context_pending.take()
        {
            self.context_writing = true;
            effects.push(McpAppHostEffect::UpdateModelContext { rpc_ids: next_ids, params });
        }
        effects
    }

    /// Process one untrusted message received from this frame's guest window (`receive`).
    pub fn receive(&mut self, data: &Value, host_context: Map<String, Value>, now_ms: f64) -> Vec<McpAppHostEffect> {
        if self.disposed {
            return Vec::new();
        }
        let Some(inbound) = parse_mcp_app_message(data) else {
            return Vec::new();
        };
        match inbound {
            McpAppInbound::Response { id } => {
                if self.host_requests.remove(&id).is_some() {
                    self.dispose();
                    return vec![McpAppHostEffect::Teardown];
                }
                Vec::new()
            }
            McpAppInbound::Notification { method, params } => {
                if !self.initialized {
                    return Vec::new();
                }
                match method.as_str() {
                    "ui/notifications/initialized" => Vec::new(),
                    "ui/notifications/size-changed" => {
                        if let Some(h) = params.get("height").and_then(Value::as_f64) {
                            vec![McpAppHostEffect::SizeChanged { height: clamp_mcp_app_height(Some(h)) }]
                        } else {
                            Vec::new()
                        }
                    }
                    "ui/notifications/request-teardown" => {
                        self.dispose();
                        vec![McpAppHostEffect::Teardown]
                    }
                    _ => Vec::new(),
                }
            }
            McpAppInbound::Request { id, method, params } => {
                self.handle_request(id, method, params, host_context, now_ms)
            }
        }
    }

    fn handle_request(
        &mut self,
        id: JsonRpcId,
        method: String,
        params: Map<String, Value>,
        host_context: Map<String, Value>,
        now_ms: f64,
    ) -> Vec<McpAppHostEffect> {
        if method == "ping" {
            return vec![McpAppHostEffect::Post(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))];
        }
        if method == "ui/initialize" {
            if self.initialized {
                return vec![self.err_post(id, error_code::INVALID_REQUEST, "App is already initialized.")];
            }
            self.initialized = true;
            self.sent_context = Some(host_context.clone());
            return vec![
                McpAppHostEffect::Post(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": MCP_APP_PROTOCOL_VERSION,
                        "hostInfo": { "name": "aiden-agent", "version": self.host_version },
                        "hostCapabilities": {
                            "openLinks": {},
                            "serverTools": {},
                            "serverResources": {},
                            "message": { "text": {} },
                            "updateModelContext": { "text": {}, "structuredContent": {} },
                            "downloadFile": {},
                            "displayModes": MCP_APP_HOST_DISPLAY_MODES
                        },
                        "hostContext": Value::Object(host_context)
                    }
                })),
                McpAppHostEffect::Post(json!({
                    "jsonrpc": "2.0",
                    "method": "ui/notifications/tool-input",
                    "params": { "arguments": Value::Object(self.tool_input.clone()) }
                })),
                McpAppHostEffect::Post(json!({
                    "jsonrpc": "2.0",
                    "method": "ui/notifications/tool-result",
                    "params": Value::Object(self.tool_result.clone())
                })),
            ];
        }
        if !self.initialized {
            return vec![self.err_post(id, error_code::INVALID_REQUEST, "Send ui/initialize first.")];
        }
        if self.in_flight >= limits::PENDING_REQUESTS {
            return vec![self.err_post(id, error_code::REFUSED, "Too many requests in flight.")];
        }

        match method.as_str() {
            "tools/call" => {
                let Some((name, arguments)) = parse_mcp_app_tool_call(&params) else {
                    return vec![self.err_post(id, error_code::INVALID_PARAMS, "Invalid tool call parameters.")];
                };
                if !self.tool_window.admit(now_ms) {
                    return vec![self.err_post(id, error_code::REFUSED, "Too many tool calls; try again shortly.")];
                }
                self.in_flight += 1;
                vec![McpAppHostEffect::CallTool { rpc_id: id, name, arguments }]
            }
            "resources/read" => {
                let Some(uri) = parse_mcp_app_resource_read(&params) else {
                    return vec![self.err_post(id, error_code::INVALID_PARAMS, "Invalid resource URI.")];
                };
                self.in_flight += 1;
                vec![McpAppHostEffect::ReadResource { rpc_id: id, uri }]
            }
            "ui/open-link" => {
                let Some(url) = parse_mcp_app_open_link(&params) else {
                    return vec![self.err_post(id, error_code::INVALID_PARAMS, "Only https links can be opened.")];
                };
                self.in_flight += 1;
                vec![McpAppHostEffect::OpenLink { rpc_id: id, url }]
            }
            "ui/message" => {
                let Some(text) = parse_mcp_app_user_message(&params) else {
                    return vec![self.err_post(id, error_code::INVALID_PARAMS, "Invalid user message.")];
                };
                self.in_flight += 1;
                vec![McpAppHostEffect::SendMessage { rpc_id: id, text }]
            }
            "ui/update-model-context" => {
                if !self.context_window.admit(now_ms) {
                    return vec![self.err_post(
                        id,
                        error_code::REFUSED,
                        "Too many context updates; try again shortly.",
                    )];
                }
                self.in_flight += 1;
                if self.context_writing {
                    let entry = self.context_pending.get_or_insert_with(|| (params.clone(), Vec::new()));
                    entry.0 = params;
                    entry.1.push(id);
                    Vec::new()
                } else {
                    self.context_writing = true;
                    vec![McpAppHostEffect::UpdateModelContext { rpc_ids: vec![id], params }]
                }
            }
            "ui/request-display-mode" => {
                let Some(mode) = parse_mcp_app_display_mode(&params) else {
                    return vec![self.err_post(id, error_code::INVALID_PARAMS, "Invalid display mode.")];
                };
                if !MCP_APP_HOST_DISPLAY_MODES.contains(&mode.as_str()) {
                    return vec![self.err_post(id, error_code::REFUSED, "Display mode not supported.")];
                }
                self.in_flight += 1;
                vec![McpAppHostEffect::RequestDisplayMode { rpc_id: id, mode }]
            }
            "ui/download-file" => {
                let Some(files) = parse_mcp_app_download(&params) else {
                    return vec![self.err_post(id, error_code::INVALID_PARAMS, "Invalid download files.")];
                };
                self.in_flight += 1;
                vec![McpAppHostEffect::DownloadFile { rpc_id: id, files }]
            }
            _ => vec![self.err_post(id, error_code::METHOD_NOT_FOUND, "Method not supported.")],
        }
    }

    fn err_post(&self, id: JsonRpcId, code: i32, message: &str) -> McpAppHostEffect {
        McpAppHostEffect::Post(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_shared::mcp_apps::{McpAppCsp, McpAppToolInfo};

    fn sample_view() -> McpAppViewV1 {
        McpAppViewV1 {
            id: "a".repeat(32),
            generation_id: "gen-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            server_name: "Demo".to_owned(),
            title: "Dashboard".to_owned(),
            unattended: false,
            tool: McpAppToolInfo { name: "show".to_owned(), title: None, description: None, input_schema: None },
            tool_input: json!({ "region": "us" }).as_object().unwrap().clone(),
            tool_result: json!({ "content": [{ "type": "text", "text": "ok" }] }).as_object().unwrap().clone(),
            csp: McpAppCsp::default(),
            prefers_border: None,
        }
    }

    #[test]
    fn handshake_sends_protocol_version_tool_input_and_result_and_enforces_rate_limits() {
        let mut host = McpAppHost::new(&sample_view(), "0.73.0");
        // Requests before ui/initialize are refused.
        let early = host.receive(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "x" } }),
            Map::new(),
            0.0,
        );
        assert!(matches!(&early[0], McpAppHostEffect::Post(v) if v["error"]["code"] == error_code::INVALID_REQUEST));

        let init = host.receive(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "ui/initialize", "params": {} }),
            Map::new(),
            10.0,
        );
        assert_eq!(init.len(), 3);
        assert!(host.initialized());
        if let McpAppHostEffect::Post(resp) = &init[0] {
            assert_eq!(resp["result"]["protocolVersion"], MCP_APP_PROTOCOL_VERSION);
        } else {
            panic!("expected initialize response");
        }

        // Size-changed notification clamps height to 80..=1600.
        let resized = host.receive(
            &json!({ "jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": { "height": 5000 } }),
            Map::new(),
            20.0,
        );
        assert_eq!(resized, vec![McpAppHostEffect::SizeChanged { height: 1600 }]);

        // Rate limit: 20 tool calls within 10s succeed (resolving each so in-flight doesn't cap first); 21st refused.
        for i in 0..limits::TOOL_CALLS {
            let eff = host.receive(
                &json!({ "jsonrpc": "2.0", "id": 100 + i, "method": "tools/call", "params": { "name": "list" } }),
                Map::new(),
                100.0 + i as f64,
            );
            assert!(matches!(eff.as_slice(), [McpAppHostEffect::CallTool { .. }]));
            host.resolve_request(JsonRpcId::Number(100 + i as i64), Ok(json!({ "content": [] })));
        }
        let over = host.receive(
            &json!({ "jsonrpc": "2.0", "id": 999, "method": "tools/call", "params": { "name": "list" } }),
            Map::new(),
            200.0,
        );
        assert!(matches!(&over[0], McpAppHostEffect::Post(v) if v["error"]["code"] == error_code::REFUSED));
    }

    #[test]
    fn model_context_updates_coalesce_while_in_flight() {
        let mut host = McpAppHost::new(&sample_view(), "0.73.0");
        let _ = host.receive(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ui/initialize" }), Map::new(), 0.0);
        let e1 = host.receive(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "ui/update-model-context", "params": { "content": [{ "type": "text", "text": "v1" }] } }),
            Map::new(),
            10.0,
        );
        assert!(
            matches!(e1.as_slice(), [McpAppHostEffect::UpdateModelContext { rpc_ids, .. }] if rpc_ids == &[JsonRpcId::Number(2)])
        );
        // Second and third coalesce while v1 is writing.
        assert!(host.receive(
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "ui/update-model-context", "params": { "content": [{ "type": "text", "text": "v2" }] } }),
            Map::new(),
            11.0,
        ).is_empty());
        assert!(host.receive(
            &json!({ "jsonrpc": "2.0", "id": 4, "method": "ui/update-model-context", "params": { "content": [{ "type": "text", "text": "v3" }] } }),
            Map::new(),
            12.0,
        ).is_empty());

        let next = host.finish_model_context_write(vec![JsonRpcId::Number(2)], Ok(()));
        assert_eq!(next.len(), 2);
        assert!(
            matches!(&next[1], McpAppHostEffect::UpdateModelContext { rpc_ids, params } if rpc_ids == &[JsonRpcId::Number(3), JsonRpcId::Number(4)] && params["content"][0]["text"] == "v3")
        );
    }
}
