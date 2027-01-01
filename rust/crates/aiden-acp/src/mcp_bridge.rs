//! Loopback MCP HTTP server offering Aiden's tools to an ACP agent (`main/services/acp/mcp-bridge.ts`).

use std::collections::HashSet;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use aiden_json::{Object as Map, Object, Value, json};
use aiden_pi_ai::Tool;
use aiden_remote_server::loopback_ports::{PortRegistration, register_listening_port};
use async_trait::async_trait;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::errors::{AcpHarnessError, AcpHarnessErrorCode};
use crate::protocol::{McpHeader, McpServer};

/// Room for the largest inline visual (512 KiB) with every byte JSON-escaped in six, plus the
/// request around it: 3.5 MiB.
const BODY_LIMIT: usize = 7 * 1024 * 1024 / 2;
/// A body over the limit is read and discarded up to this many bytes and for this long, so the 413
/// that follows reaches an agent still sending.
const DRAIN_LIMIT: usize = 16 * 1024 * 1024;
const DRAIN_TIME: std::time::Duration = std::time::Duration::from_secs(5);
const SCHEMA_LIMIT: usize = 64 * 1024;
const MAX_TOOLS: usize = 64;
pub const BRIDGE_SERVER_NAME: &str = "aiden";
pub const BRIDGE_TOOL_PREFIX: &str = "aiden_";
/// `BRIDGE_TOOL_NAMING_NOTE`: told to every agent that has the bridge. Aiden's instructions name its
/// tools without the prefix, and an agent would look for a tool of its own that does not exist.
pub const BRIDGE_TOOL_NAMING_NOTE: &str = "Aiden's own tools come from its `aiden` MCP server, each named `aiden_` followed by the name Aiden's instructions use: render_artifact is `aiden_render_artifact`, and visualize_guide is `aiden_visualize_guide`. When the instructions name a tool you have under that prefix, call it; for any other tool they name, use your own equivalent.";

#[derive(Debug, Clone)]
pub struct BridgeInvocation {
    pub id: String,
    pub name: String,
    pub arguments: Object,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCallToolResult {
    pub content: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

impl McpCallToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self { content: vec![json!({ "type": "text", "text": text.into() })], is_error: Some(false) }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { content: vec![json!({ "type": "text", "text": text.into() })], is_error: Some(true) }
    }
}

#[async_trait]
pub trait McpBridgeHandler: Send + Sync {
    async fn on_call(&self, invocation: BridgeInvocation) -> McpCallToolResult;
}

#[derive(Debug, Clone)]
struct BridgeTool {
    mcp_name: String,
    host_name: String,
    description: String,
    input_schema: Value,
    original_schema: Value,
}

struct BridgeState {
    tools: Vec<BridgeTool>,
    omissions: Vec<String>,
}

struct RunningServer {
    url: String,
    cancel: CancellationToken,
    _port_registration: PortRegistration,
    task: tokio::task::JoinHandle<()>,
}

pub struct AcpMcpBridge {
    token: String,
    handler: Arc<dyn McpBridgeHandler>,
    state: Arc<Mutex<BridgeState>>,
    running: Mutex<Option<RunningServer>>,
}

impl AcpMcpBridge {
    pub fn new(tools: &[Tool], handler: Arc<dyn McpBridgeHandler>) -> Self {
        let mut omissions = Vec::new();
        let projected = project_tools(tools, &mut omissions);
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        Self {
            token,
            handler,
            state: Arc::new(Mutex::new(BridgeState { tools: projected, omissions })),
            running: Mutex::new(None),
        }
    }

    pub fn omissions(&self) -> Vec<String> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).omissions.clone()
    }

    pub fn fingerprint(&self) -> String {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<Value> = state.tools.iter().map(|t| json!([t.mcp_name, t.input_schema])).collect();
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_owned())
    }

    pub fn set_tools(&self, tools: &[Tool]) {
        let mut omissions = Vec::new();
        let projected = project_tools(tools, &mut omissions);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.tools = projected;
        state.omissions = omissions;
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tools.is_empty()
    }

    pub fn host_name_for(&self, mcp_name: &str) -> Option<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.tools.iter().find(|t| t.mcp_name == mcp_name).map(|t| t.host_name.clone())
    }

    pub async fn start(&self) -> Result<McpServer, AcpHarnessError> {
        if let Some(existing) = self.running.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            return Ok(self.descriptor(&existing.url));
        }
        let listener = aiden_core::spawn_lock::bind_nonblocking(SocketAddr::from(([127, 0, 0, 1], 0)))
            .and_then(TcpListener::from_std)
            .map_err(|_| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, "The tool bridge could not start."))?;
        let addr = listener
            .local_addr()
            .map_err(|_| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, "The tool bridge could not start."))?;
        let port_reg = register_listening_port(addr.port());
        let url = format!("http://127.0.0.1:{}/mcp", addr.port());
        let cancel = CancellationToken::new();
        let server_cancel = cancel.clone();
        let token = self.token.clone();
        let state = Arc::clone(&self.state);
        let handler = Arc::clone(&self.handler);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = server_cancel.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let io = TokioIo::new(stream);
                        let tok = token.clone();
                        let st = Arc::clone(&state);
                        let hd = Arc::clone(&handler);
                        tokio::spawn(async move {
                            let svc = service_fn(move |req| {
                                handle_http(req, tok.clone(), Arc::clone(&st), Arc::clone(&hd))
                            });
                            drop(http1::Builder::new().serve_connection(io, svc).await);
                        });
                    }
                }
            }
        });

        let desc = self.descriptor(&url);
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(RunningServer { url, cancel, _port_registration: port_reg, task });
        Ok(desc)
    }

    pub async fn close(&self) {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(srv) = running {
            srv.cancel.cancel();
            drop(srv.task.await);
            drop(srv._port_registration);
        }
    }

    fn descriptor(&self, url: &str) -> McpServer {
        McpServer::Http {
            name: BRIDGE_SERVER_NAME.to_owned(),
            url: url.to_owned(),
            headers: vec![McpHeader { name: "Authorization".to_owned(), value: format!("Bearer {}", self.token) }],
        }
    }
}

/// The request's body, or `None` when it is over [`BODY_LIMIT`] by its declared length or as it
/// arrives. A larger body is drained, not kept.
async fn read_body(mut body: Incoming, declared: Option<usize>) -> Result<Option<Vec<u8>>, hyper::Error> {
    if declared.is_some_and(|length| length > DRAIN_LIMIT) {
        return Ok(None);
    }
    let mut kept = Vec::new();
    if declared.is_none_or(|length| length <= BODY_LIMIT) {
        loop {
            let Some(frame) = body.frame().await else { return Ok(Some(kept)) };
            let Ok(chunk) = frame?.into_data() else { continue };
            if kept.len() + chunk.len() > BODY_LIMIT {
                break;
            }
            kept.extend_from_slice(&chunk);
        }
    }
    let mut size = std::mem::take(&mut kept).len();
    let drain = async {
        while let Some(Ok(frame)) = body.frame().await {
            size += frame.data_ref().map_or(0, Bytes::len);
            if size > DRAIN_LIMIT {
                break;
            }
        }
    };
    drop(tokio::time::timeout(DRAIN_TIME, drain).await);
    Ok(None)
}

async fn handle_http(
    req: Request<Incoming>,
    token: String,
    state: Arc<Mutex<BridgeState>>,
    handler: Arc<dyn McpBridgeHandler>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    if req.uri().path() != "/mcp" || req.method() != Method::POST {
        return Ok(Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))));
    }
    let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok());
    if !valid_bearer(auth, &token) {
        return Ok(Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))));
    }

    let declared = req.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok());
    let collected = match read_body(req.into_body(), declared).await {
        Ok(Some(body)) => body,
        // Say why, so the agent can send something smaller instead of retrying.
        Ok(None) => {
            let mut response = json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &json!({"jsonrpc":"2.0","id":null,"error":{
                    "code":-32600,
                    "message":"The tool request is larger than Aiden accepts (3.5 MiB).",
                }}),
            );
            response.headers_mut().insert("connection", http::HeaderValue::from_static("close"));
            return Ok(response);
        }
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ));
        }
    };
    let Ok(body) = serde_json::from_slice::<Value>(&collected) else {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
        ));
    };

    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or(Value::Null);

    let result_val = match method {
        "initialize" => json!({
            "protocolVersion": "2025-03-26",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "aiden-tools", "version": "1.0.0" }
        }),
        "notifications/initialized" => {
            return Ok(Response::builder()
                .status(StatusCode::ACCEPTED)
                .body(Full::new(Bytes::new()))
                .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))));
        }
        "tools/list" => {
            let tools: Vec<Value> = {
                let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "name": t.mcp_name,
                            "description": t.description,
                            "inputSchema": t.input_schema,
                        })
                    })
                    .collect()
            };
            json!({ "tools": tools })
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args_val = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let tool = {
                let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.tools.iter().find(|t| t.mcp_name == name).cloned()
            };
            let call_result = match tool {
                None => McpCallToolResult::error("That Aiden tool is not available in this turn."),
                Some(t) => match validate_against_schema(&t.original_schema, &args_val) {
                    Ok(true) => {
                        let args_obj = args_val.as_object().cloned().unwrap_or_default();
                        handler
                            .on_call(BridgeInvocation {
                                id: format!("acp-{}", Uuid::new_v4()),
                                name: t.host_name,
                                arguments: args_obj,
                            })
                            .await
                    }
                    Ok(false) => McpCallToolResult::error("The arguments do not match the tool's schema."),
                    Err(()) => McpCallToolResult::error("The tool's schema could not validate these arguments."),
                },
            };
            aiden_json::to_value(&call_result).unwrap_or(Value::Null)
        }
        _ => {
            return Ok(json_response(
                StatusCode::OK,
                &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
            ));
        }
    };

    Ok(json_response(StatusCode::OK, &json!({ "jsonrpc": "2.0", "id": id, "result": result_val })))
}

fn json_response(status: StatusCode, body: &Value) -> Response<Full<Bytes>> {
    let bytes = serde_json::to_vec(body).unwrap_or_default();
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(bytes)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn valid_bearer(header: Option<&str>, token: &str) -> bool {
    let actual = header.unwrap_or("").as_bytes();
    let expected = format!("Bearer {token}");
    let expected = expected.as_bytes();
    actual.len() == expected.len() && bool::from(actual.ct_eq(expected))
}

fn validate_against_schema(schema: &Value, instance: &Value) -> Result<bool, ()> {
    let schema_json: serde_json::Value = serde_json::to_value(schema).map_err(|_| ())?;
    let instance_json: serde_json::Value = serde_json::to_value(instance).map_err(|_| ())?;
    let validator = jsonschema::validator_for(&schema_json).map_err(|_| ())?;
    Ok(validator.is_valid(&instance_json))
}

fn project_tools(tools: &[Tool], omissions: &mut Vec<String>) -> Vec<BridgeTool> {
    let mut output = Vec::new();
    let mut names = HashSet::new();
    for tool in tools {
        if output.len() >= MAX_TOOLS {
            omissions.push(format!("Tool limit {MAX_TOOLS} reached"));
            break;
        }
        let raw_name = format!("{BRIDGE_TOOL_PREFIX}{}", tool.name);
        let mcp_name: String = raw_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .take(64)
            .collect();
        if names.contains(&mcp_name) {
            omissions.push(format!("{}: duplicate projected name", tool.name));
            continue;
        }
        let sanitized = sanitize_schema(&tool.parameters, 0);
        let valid_obj = sanitized.as_ref().is_some_and(|s| {
            s.get("type").and_then(Value::as_str) == Some("object")
                && serde_json::to_string(s).is_ok_and(|j| j.len() <= SCHEMA_LIMIT)
        });
        let Some(input_schema) = sanitized.filter(|_| valid_obj) else {
            omissions.push(format!("{}: schema must be a bounded object", tool.name));
            continue;
        };
        names.insert(mcp_name.clone());
        output.push(BridgeTool {
            mcp_name,
            host_name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema,
            original_schema: tool.parameters.clone(),
        });
    }
    output
}

const SCALAR_KEYS: [&str; 11] = [
    "type",
    "title",
    "description",
    "format",
    "pattern",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
];

fn is_json_scalar(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_))
}

fn is_json_value(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
        Value::Array(arr) => arr.iter().all(is_json_value),
        Value::Object(map) => map.values().all(is_json_value),
    }
}

/// Reduce a TypeBox/JSON schema to the JSON-Schema subset Gemini-style function calling accepts (`sanitizeSchema`).
pub fn sanitize_schema(value: &Value, depth: usize) -> Option<Value> {
    if depth > 16 {
        return None;
    }
    let source = value.as_object()?;
    let mut output = Map::new();

    for key in SCALAR_KEYS {
        if let Some(candidate) = source.get(key)
            && matches!(candidate, Value::String(_) | Value::Number(_) | Value::Bool(_))
        {
            output.insert(key.to_owned(), candidate.clone());
        }
    }
    if let Some(req) = source.get("required").and_then(Value::as_array) {
        let strings: Vec<Value> = req.iter().filter(|v| v.as_str().is_some()).cloned().collect();
        output.insert("required".to_owned(), Value::Array(strings));
    }
    if let Some(en) = source.get("enum").and_then(Value::as_array) {
        let scalars: Vec<Value> = en.iter().filter(|v| is_json_scalar(v)).cloned().collect();
        output.insert("enum".to_owned(), Value::Array(scalars));
    }
    if let Some(c) = source.get("const")
        && is_json_scalar(c)
    {
        output.insert("enum".to_owned(), Value::Array(vec![c.clone()]));
    }
    if let Some(def) = source.get("default")
        && is_json_value(def)
    {
        output.insert("default".to_owned(), def.clone());
    }
    if let Some(ap) = source.get("additionalProperties") {
        if ap.as_bool().is_some() {
            output.insert("additionalProperties".to_owned(), ap.clone());
        } else if ap.is_object()
            && let Some(sanitized) = sanitize_schema(ap, depth + 1)
        {
            output.insert("additionalProperties".to_owned(), sanitized);
        }
    }
    if let Some(props) = source.get("properties").and_then(Value::as_object) {
        let mut sanitized_props = Map::new();
        for (name, schema) in props {
            if let Some(s) = sanitize_schema(schema, depth + 1) {
                sanitized_props.insert(name.clone(), s);
            } else if schema.is_object() {
                sanitized_props.insert(name.clone(), Value::Object(Map::new()));
            }
        }
        if let Some(Value::Array(req)) = output.get("required") {
            let filtered: Vec<Value> =
                req.iter().filter(|v| v.as_str().is_some_and(|n| sanitized_props.contains_key(n))).cloned().collect();
            output.insert("required".to_owned(), Value::Array(filtered));
        }
        output.insert("properties".to_owned(), Value::Object(sanitized_props));
    }
    if let Some(items) = source.get("items")
        && let Some(s) = sanitize_schema(items, depth + 1)
    {
        output.insert("items".to_owned(), s);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(variants) = source.get(key).and_then(Value::as_array) {
            let sanitized: Vec<Value> = variants.iter().filter_map(|v| sanitize_schema(v, depth + 1)).collect();
            if !sanitized.is_empty() {
                output.insert(key.to_owned(), Value::Array(sanitized));
            }
        }
    }
    if !output.contains_key("type") && output.contains_key("properties") {
        output.insert("type".to_owned(), Value::String("object".into()));
    }
    if !output.contains_key("type") && output.contains_key("items") {
        output.insert("type".to_owned(), Value::String("array".into()));
    }
    if output.is_empty() { None } else { Some(Value::Object(output)) }
}
