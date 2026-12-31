#![forbid(unsafe_code)]
//! Protocol-faithful fake ACP harness binary built in-tree for loopback/stdio tests
//! (1:1 Rust port of `main/services/acp/fixtures/fake-acp-agent.mjs`).
//!
//! Speaks real ACP JSON-RPC 2.0 over stdin/stdout NDJSON and supports every scripted prompt:
//! `echo:`, `think:`, `edit:`, `stream-diff`, `tool-updates:`, `read:`, `exec`, `question`,
//! `bridge:`, `bridge-late:`, `bridge-abandon:`, `bridge-disconnect:`,
//! `bridge-disconnect-beside:`, `write:`, `read-later:`, `slow`, `crash` (`crash:<stderr>`), `history`, `prompt-dump`, plus `authenticate` (loopback HTTP redirect listener + `BROWSER`
//! hook), `initialize`, `session/new`, `session/resume`, `session/set_config_option`,
//! `session/cancel`, and `logout`.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, mpsc, oneshot};

const MODELS: [&str; 3] = ["fake-flash-low", "fake-flash-high", "fake-pro"];
const MODES: [&str; 3] = ["default", "auto_edit", "yolo"];

#[derive(Clone)]
struct McpHttpServer {
    url: String,
    headers: Vec<(String, String)>,
}

struct SessionState {
    id: String,
    cwd: String,
    mcp_servers: Vec<McpHttpServer>,
    model: String,
    mode: String,
    prompts: usize,
    cancelled: bool,
    wake: Arc<Notify>,
}

struct AgentState {
    env: aiden_core::EnvSnapshot,
    log_file: Option<PathBuf>,
    state_file: Option<PathBuf>,
    sessions: Mutex<HashMap<String, Arc<Mutex<SessionState>>>>,
    out_tx: mpsc::UnboundedSender<String>,
    next_client_id: AtomicI64,
    pending_client: Mutex<HashMap<i64, oneshot::Sender<Result<Value, String>>>>,
}

impl AgentState {
    fn env_str(&self, key: &str) -> Option<String> {
        self.env.get(key).filter(|s| !s.is_empty()).map(str::to_owned)
    }

    fn log(&self, mut entry: Value) {
        let Some(ref path) = self.log_file else { return };
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("pid".to_owned(), json!(std::process::id()));
        }
        if let Ok(line) = serde_json::to_string(&entry)
            && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
        {
            // One write with its newline: entries of two threads must not join into one line.
            drop(f.write_all(format!("{line}\n").as_bytes()));
        }
    }

    fn load_state(&self) -> serde_json::Map<String, Value> {
        let Some(ref path) = self.state_file else {
            return serde_json::Map::new();
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return serde_json::Map::new();
        };
        serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()
    }

    fn save_state(&self, state: &serde_json::Map<String, Value>) {
        let Some(ref path) = self.state_file else { return };
        if let Ok(raw) = serde_json::to_string(state) {
            drop(std::fs::write(path, raw));
        }
    }

    fn send_json(&self, msg: &Value) {
        if let Ok(line) = serde_json::to_string(msg) {
            drop(self.out_tx.send(line));
        }
    }

    fn session_update(&self, session_id: &str, update: Value) {
        self.send_json(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": session_id, "update": update }
        }));
    }

    async fn client_request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_client_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending_client.lock().await.insert(id, tx);
        self.send_json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        match rx.await {
            Ok(res) => res,
            Err(_) => Err("client connection closed".to_owned()),
        }
    }
}

fn config_options(model: &str, mode: &str) -> Value {
    json!([
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": model,
            "options": MODELS.iter().map(|v| json!({ "value": v, "name": v })).collect::<Vec<_>>(),
        },
        {
            "id": "mode",
            "name": "Mode",
            "category": "mode",
            "type": "select",
            "currentValue": mode,
            "options": MODES.iter().map(|v| json!({ "value": v, "name": v })).collect::<Vec<_>>(),
        }
    ])
}

fn parse_mcp_servers(val: Option<&Value>) -> Vec<McpHttpServer> {
    let mut out = Vec::new();
    let Some(arr) = val.and_then(Value::as_array) else { return out };
    for entry in arr {
        if entry.get("type").and_then(Value::as_str) != Some("http") {
            continue;
        }
        let Some(url) = entry.get("url").and_then(Value::as_str) else { continue };
        let headers = entry
            .get("headers")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|h| Some((h.get("name")?.as_str()?.to_owned(), h.get("value")?.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        out.push(McpHttpServer { url: url.to_owned(), headers });
    }
    out
}

/// One Streamable HTTP MCP client session (`new Client(...)` + `client.connect(transport)`):
/// `initialize`, then `notifications/initialized`, then requests that carry the
/// `Mcp-Session-Id` the server assigned (none for a stateless server) and the negotiated
/// `MCP-Protocol-Version`.
struct McpClient {
    server: McpHttpServer,
    session_id: Option<String>,
    protocol_version: String,
    next_id: AtomicI64,
}

/// The MCP protocol version the SDK client offers.
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

impl McpClient {
    async fn connect(server: &McpHttpServer) -> Result<Self, String> {
        let mut client = Self {
            server: server.clone(),
            session_id: None,
            protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
            next_id: AtomicI64::new(0),
        };
        let (session_id, body) = client
            .post(
                json!({
                    "jsonrpc": "2.0",
                    "id": client.next_id.fetch_add(1, Ordering::SeqCst),
                    "method": "initialize",
                    "params": {
                        "protocolVersion": MCP_PROTOCOL_VERSION,
                        "capabilities": {},
                        "clientInfo": { "name": "fake-agent", "version": "1.0.0" }
                    }
                }),
                None,
            )
            .await?;
        let result = rpc_result(body)?;
        if let Some(version) = result.get("protocolVersion").and_then(Value::as_str) {
            client.protocol_version = version.to_owned();
        }
        client.session_id = session_id;
        client.post(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), None).await?;
        Ok(client)
    }

    async fn request(&self, method: &str, params: Value, timeout_ms: Option<u64>) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (_, body) =
            self.post(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), timeout_ms).await?;
        rpc_result(body)
    }

    async fn call_tool(&self, name: &str, value: &str, timeout_ms: Option<u64>) -> Result<String, String> {
        let result =
            self.request("tools/call", json!({ "name": name, "arguments": { "value": value } }), timeout_ms).await?;
        Ok(result
            .get("content")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|item| item.get("text").and_then(Value::as_str)).collect::<String>())
            .unwrap_or_default())
    }

    /// `client.close()`: a session the server assigned is ended with `DELETE`.
    async fn close(&self) {
        let Some(session_id) = self.session_id.clone() else { return };
        let url = self.server.url.clone();
        let headers = self.server.headers.clone();
        drop(
            tokio::task::spawn_blocking(move || {
                let agent =
                    ureq::Agent::new_with_config(ureq::Agent::config_builder().http_status_as_error(false).build());
                let mut req = agent.delete(&url).header("mcp-session-id", session_id.as_str());
                for (name, value) in &headers {
                    req = req.header(name.as_str(), value.as_str());
                }
                drop(req.call());
            })
            .await,
        );
    }

    /// One POST. Returns the `Mcp-Session-Id` response header and the JSON-RPC message, if any
    /// (a notification is answered with 202 and no body).
    async fn post(&self, body: Value, timeout_ms: Option<u64>) -> Result<(Option<String>, Option<Value>), String> {
        let url = self.server.url.clone();
        let headers = self.server.headers.clone();
        let session_id = self.session_id.clone();
        let protocol_version = self.protocol_version.clone();
        let is_initialize = body.get("method").and_then(Value::as_str) == Some("initialize");
        let payload = serde_json::to_string(&body).map_err(|e| e.to_string())?;
        let fut = tokio::task::spawn_blocking(move || {
            let mut cfg = ureq::Agent::config_builder().http_status_as_error(false);
            if let Some(ms) = timeout_ms {
                cfg = cfg.timeout_global(Some(Duration::from_millis(ms)));
            }
            let agent = ureq::Agent::new_with_config(cfg.build());
            let mut req = agent
                .post(&url)
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream");
            if !is_initialize {
                req = req.header("mcp-protocol-version", protocol_version.as_str());
            }
            if let Some(id) = &session_id {
                req = req.header("mcp-session-id", id.as_str());
            }
            for (name, value) in &headers {
                req = req.header(name.as_str(), value.as_str());
            }
            let mut resp = req.send(payload.as_bytes()).map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let assigned = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_owned);
            let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
            if status >= 400 {
                return Err(format!("HTTP {status}: {text}"));
            }
            if text.trim().is_empty() {
                return Ok((assigned, None));
            }
            // Plain JSON, or the SSE `data: {...}` line of a streamed response.
            let json_line = if text.trim_start().starts_with('{') {
                text.trim().to_owned()
            } else {
                text.lines()
                    .filter_map(|l| l.strip_prefix("data:").map(str::trim))
                    .find(|l| l.starts_with('{'))
                    .ok_or_else(|| "MCP response carried no JSON-RPC message".to_owned())?
                    .to_owned()
            };
            let value = serde_json::from_str::<Value>(&json_line).map_err(|e| e.to_string())?;
            Ok((assigned, Some(value)))
        });
        match timeout_ms {
            Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), fut).await {
                Ok(Ok(res)) => res,
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("timeout".to_owned()),
            },
            None => fut.await.map_err(|e| e.to_string())?,
        }
    }
}

/// The `result` of a JSON-RPC response, or its `error` message.
fn rpc_result(body: Option<Value>) -> Result<Value, String> {
    let body = body.ok_or_else(|| "MCP request got no response".to_owned())?;
    if let Some(err) = body.get("error") {
        return Err(err.get("message").and_then(Value::as_str).unwrap_or("MCP error").to_owned());
    }
    Ok(body.get("result").cloned().unwrap_or(Value::Null))
}

async fn handle_authenticate(state: &Arc<AgentState>, params: &Value) -> Result<Value, (i64, String)> {
    let method_id = params.get("methodId").and_then(Value::as_str).unwrap_or("");
    state.log(json!({ "method": "authenticate", "methodId": method_id }));
    let browser = state.env_str("BROWSER");
    let gemini_home = state.env_str("GEMINI_HOME");
    let (Some(browser), Some(gemini_home)) = (browser, gemini_home) else {
        return Ok(json!({}));
    };

    let oauth_state = format!("{:x}", uuid::Uuid::new_v4().as_u128());
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| (-32000, format!("bind failed: {e}")))?;
    let port = listener.local_addr().map_err(|e| (-32000, format!("local_addr failed: {e}")))?.port();

    let (done_tx, done_rx) = oneshot::channel::<Result<(), (i64, String)>>();
    let done_slot = Arc::new(Mutex::new(Some(done_tx)));
    let expected_state = oauth_state.clone();
    let home_dir = PathBuf::from(gemini_home);

    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let io = TokioIo::new(stream);
            let slot = Arc::clone(&done_slot);
            let expected = expected_state.clone();
            let home = home_dir.clone();
            let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                let slot = Arc::clone(&slot);
                let expected = expected.clone();
                let home = home.clone();
                async move {
                    let uri = req.uri().to_string();
                    let full = format!("http://127.0.0.1{uri}");
                    let outcome = match url::Url::parse(&full) {
                        Ok(parsed) => {
                            let st = parsed.query_pairs().find(|(k, _)| k == "state").map(|(_, v)| v.into_owned());
                            let err = parsed.query_pairs().find(|(k, _)| k == "error").map(|(_, v)| v.into_owned());
                            if st.as_deref() != Some(expected.as_str()) {
                                Err((-32000, "state mismatch".to_owned()))
                            } else if let Some(e) = err {
                                Err((-32000, format!("Google sign-in failed: {e}")))
                            } else {
                                let dir = home.join("antigravity-acp");
                                drop(std::fs::create_dir_all(&dir));
                                drop(std::fs::write(dir.join("acp_token.json"), r#"{"refresh_token":"1//fake"}"#));
                                Ok(())
                            }
                        }
                        Err(e) => Err((-32000, e.to_string())),
                    };
                    if let Some(tx) = slot.lock().await.take() {
                        drop(tx.send(outcome));
                    }
                    Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from_static(b"ok"))))
                }
            });
            drop(http1::Builder::new().serve_connection(io, svc).await);
        }
    });

    let redirect = format!("http://127.0.0.1:{port}/");
    let mut target =
        url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth").map_err(|e| (-32000, e.to_string()))?;
    target
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("state", &oauth_state)
        .append_pair("redirect_uri", &redirect);

    // Like Python's webbrowser: inherit stderr so BROWSER hook prints the marker URL to stderr.
    drop(
        tokio::process::Command::new(&browser)
            .arg(target.as_str())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn(),
    );

    match done_rx.await {
        Ok(Ok(())) => Ok(json!({})),
        Ok(Err(e)) => Err(e),
        Err(_) => Err((-32000, "auth listener closed".to_owned())),
    }
}

async fn handle_prompt(state: &Arc<AgentState>, params: &Value) -> Result<Value, (i64, String)> {
    let session_id = params.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
    let session_arc =
        state.sessions.lock().await.get(&session_id).cloned().ok_or_else(|| (-32602, "Unknown session".to_owned()))?;

    let prompt_blocks = params.get("prompt").and_then(Value::as_array).cloned().unwrap_or_default();
    let texts: Vec<&str> = prompt_blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect();
    let text = texts.last().copied().unwrap_or("").to_owned();

    let (cwd, model, mode, prompts_count, mcp_servers, wake) = {
        let mut s = session_arc.lock().await;
        s.cancelled = false;
        s.prompts += 1;
        let mut disk = state.load_state();
        disk.insert(s.id.clone(), json!({ "cwd": s.cwd, "prompts": s.prompts }));
        state.save_state(&disk);
        (s.cwd.clone(), s.model.clone(), s.mode.clone(), s.prompts, s.mcp_servers.clone(), Arc::clone(&s.wake))
    };

    let block_types: Vec<Value> = prompt_blocks.iter().map(|b| b.get("type").cloned().unwrap_or(Value::Null)).collect();
    let context_text = prompt_blocks.first().and_then(|b| b.get("resource")).and_then(|r| r.get("text")).cloned();
    state.log(json!({
        "method": "prompt",
        "sessionId": session_id,
        "model": model,
        "mode": mode,
        "blocks": block_types,
        "contextText": context_text,
        "text": text,
        "texts": texts,
    }));

    let say = |value: &str| {
        state.session_update(
            &session_id,
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": value }
            }),
        );
    };

    let (command, argument) = match text.split_once(':') {
        Some((cmd, arg)) => (cmd, arg),
        None => (text.as_str(), ""),
    };

    match command {
        "stream-diff" => {
            let file = PathBuf::from(&cwd).join("streamed.txt").to_string_lossy().into_owned();
            let make_content = |count: usize| -> Value {
                let n = if argument == "unchanged" { 300 } else { count };
                let new_text: String = (0..n).map(|i| format!("new {i}\n")).collect();
                json!([{ "type": "diff", "path": file, "oldText": "old line\n", "newText": new_text }])
            };
            state.session_update(
                &session_id,
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "stream-1",
                    "title": "Edit streamed.txt",
                    "kind": "edit",
                    "status": "in_progress",
                    "content": make_content(0),
                }),
            );
            for count in 1..=300 {
                state.session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "stream-1",
                        "title": "Edit streamed.txt",
                        "kind": "edit",
                        "status": "in_progress",
                        "content": make_content(count),
                        "rawInput": { "text": format!("chunk {count}") },
                    }),
                );
            }
            state.session_update(
                &session_id,
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "stream-1",
                    "status": "completed",
                }),
            );
        }
        "tool-updates" => {
            if let Ok(entries) = serde_json::from_str::<Vec<Value>>(argument) {
                for entry in entries {
                    if let Some(perm) = entry.get("permission") {
                        if let Ok(resp) = state
                            .client_request(
                                "session/request_permission",
                                json!({
                                    "sessionId": session_id,
                                    "toolCall": perm,
                                    "options": [
                                        { "optionId": "allow", "name": "Allow once", "kind": "allow_once" },
                                        { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
                                    ]
                                }),
                            )
                            .await
                        {
                            state.log(json!({ "method": "permissionResult", "outcome": resp.get("outcome") }));
                        }
                    } else if let Some(write) = entry.get("write") {
                        drop(
                            state
                                .client_request(
                                    "fs/write_text_file",
                                    json!({
                                        "sessionId": session_id,
                                        "path": write.get("path"),
                                        "content": write.get("content"),
                                    }),
                                )
                                .await,
                        );
                    } else {
                        state.session_update(&session_id, entry);
                    }
                }
            }
        }
        "echo" => {
            say(argument);
        }
        "think" => {
            state.session_update(
                &session_id,
                json!({
                    "sessionUpdate": "agent_thought_chunk",
                    "content": { "type": "text", "text": "pondering" }
                }),
            );
            say(argument);
        }
        "edit" => {
            let tool_call_id = "edit-1";
            state.session_update(
                &session_id,
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": tool_call_id,
                    "title": format!("Edit {argument}"),
                    "kind": "edit",
                    "status": "pending",
                    "locations": [{ "path": argument }]
                }),
            );
            let mut denied = false;
            if mode != "yolo" {
                let resp = state
                    .client_request(
                        "session/request_permission",
                        json!({
                            "sessionId": session_id,
                            "toolCall": {
                                "toolCallId": tool_call_id,
                                "title": format!("Edit {argument}"),
                                "kind": "edit",
                                "locations": [{ "path": argument }]
                            },
                            "options": [
                                { "optionId": "allow", "name": "Allow once", "kind": "allow_once" },
                                {
                                    "optionId": "always",
                                    "name": "Allow for this chat",
                                    "kind": "allow_always",
                                    "_meta": { "agy.security.warning": { "title": "Careful", "message": "Prompt injection risk" } }
                                },
                                { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
                            ]
                        }),
                    )
                    .await;
                match resp {
                    Ok(val) => {
                        let outcome = val.get("outcome").cloned().unwrap_or(Value::Null);
                        state.log(json!({ "method": "permissionResult", "outcome": outcome }));
                        let selected = outcome.get("outcome").and_then(Value::as_str) == Some("selected");
                        let opt_id = outcome.get("optionId").and_then(Value::as_str);
                        if !selected || opt_id == Some("deny") {
                            denied = true;
                        }
                    }
                    Err(_) => denied = true,
                }
            }
            if denied {
                state.session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": tool_call_id,
                        "status": "failed"
                    }),
                );
                say("edit denied");
            } else {
                let written = match state
                    .client_request(
                        "fs/write_text_file",
                        json!({
                            "sessionId": session_id,
                            "path": argument,
                            "content": "new line\n"
                        }),
                    )
                    .await
                {
                    Ok(_) => "edit applied".to_owned(),
                    Err(msg) => format!("write refused: {msg}"),
                };
                state.session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": tool_call_id,
                        "status": if written == "edit applied" { "completed" } else { "failed" },
                        "content": [{ "type": "diff", "path": argument, "oldText": "old line\n", "newText": "new line\n" }]
                    }),
                );
                say(&written);
            }
        }
        "read" => {
            match state.client_request("fs/read_text_file", json!({ "sessionId": session_id, "path": argument })).await
            {
                Ok(val) => {
                    let content = val.get("content").and_then(Value::as_str).unwrap_or("");
                    say(&format!("read:{content}"));
                }
                Err(msg) => say(&format!("read refused: {msg}")),
            }
        }
        "exec" => {
            let tool_call_id = "exec-1";
            state.session_update(
                &session_id,
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": tool_call_id,
                    "title": "rm -rf build",
                    "kind": "execute",
                    "status": "pending"
                }),
            );
            let allowed = if mode == "yolo" {
                true
            } else {
                match state
                    .client_request(
                        "session/request_permission",
                        json!({
                            "sessionId": session_id,
                            "toolCall": { "toolCallId": tool_call_id, "title": "rm -rf build", "kind": "execute" },
                            "options": [
                                { "optionId": "allow", "name": "Allow once", "kind": "allow_once" },
                                { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
                            ]
                        }),
                    )
                    .await
                {
                    Ok(val) => {
                        let outcome = val.get("outcome").cloned().unwrap_or(Value::Null);
                        outcome.get("outcome").and_then(Value::as_str) == Some("selected")
                            && outcome.get("optionId").and_then(Value::as_str) == Some("allow")
                    }
                    Err(_) => false,
                }
            };
            state.session_update(
                &session_id,
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": tool_call_id,
                    "status": if allowed { "completed" } else { "failed" }
                }),
            );
            say(if allowed { "command ran" } else { "command denied" });
        }
        "question" => {
            let answer = match state
                .client_request(
                    "session/request_permission",
                    json!({
                        "sessionId": session_id,
                        "toolCall": { "toolCallId": "interaction_42", "title": "Which color?", "kind": "other" },
                        "options": [
                            { "optionId": "red", "name": "Red", "kind": "allow_once" },
                            { "optionId": "blue", "name": "Blue", "kind": "allow_once" }
                        ]
                    }),
                )
                .await
            {
                Ok(val) => {
                    let outcome = val.get("outcome").cloned().unwrap_or(Value::Null);
                    if outcome.get("outcome").and_then(Value::as_str) == Some("selected") {
                        outcome.get("optionId").and_then(Value::as_str).unwrap_or("none").to_owned()
                    } else {
                        "none".to_owned()
                    }
                }
                Err(_) => "none".to_owned(),
            };
            say(&format!("answer:{answer}"));
        }
        "bridge" => {
            let Some(server) = mcp_servers.first() else {
                say("no bridge");
                return Ok(
                    json!({ "stopReason": "end_turn", "usage": { "totalTokens": 15, "inputTokens": 10, "outputTokens": 5 } }),
                );
            };
            let client = McpClient::connect(server).await.map_err(|e| (-32603, e))?;
            let tools = client.request("tools/list", json!({}), None).await.map_err(|e| (-32603, e))?;
            let names: Vec<String> = tools
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter().filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned)).collect()
                })
                .unwrap_or_default();
            state.log(json!({ "method": "bridgeTools", "names": names }));
            state.session_update(
                &session_id,
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "mcp-1",
                    "title": format!("aiden/{argument}"),
                    "kind": "other",
                    "status": "in_progress",
                    "_meta": { "is_mcp_tool_call": true }
                }),
            );
            let result_text = client.call_tool(argument, "hello", None).await.map_err(|e| (-32603, e))?;
            client.close().await;
            say(&format!("bridge:{result_text}"));
        }
        // Draws an inline visual through Aiden's bridge, as an agent asked for a chart does.
        "bridge-draw" => {
            let Some(server) = mcp_servers.first() else { return Err((-32603, "no bridge".to_owned())) };
            let client = McpClient::connect(server).await.map_err(|e| (-32603, e))?;
            let html = "<div id='chart'>Revenue up 12%</div>";
            let call = json!({ "name": "aiden_render_artifact", "arguments": { "title": argument, "html": html } });
            let result = client.request("tools/call", call, None).await.map_err(|e| (-32603, e))?;
            client.close().await;
            state.log(json!({ "method": "bridgeDraw", "result": result }));
            say("drawn");
        }
        "bridge-late" | "bridge-abandon" => {
            let Some(server) = mcp_servers.first() else {
                return Err((-32603, "no bridge".to_owned()));
            };
            let client = McpClient::connect(server).await.map_err(|e| (-32603, e))?;
            let timeout = (command == "bridge-abandon").then_some(300);
            let call = |value: &'static str| {
                let client = &client;
                async move { client.call_tool(argument, value, timeout).await.unwrap_or_else(|_| "gave-up".to_owned()) }
            };
            let results = if command == "bridge-late" {
                let second = async {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    call("second").await
                };
                let (r1, r2) = tokio::join!(call("first"), second);
                vec![r1, r2]
            } else {
                vec![call("only").await]
            };
            client.close().await;
            say(&format!("{command}:{}", results.join(",")));
        }
        "read-later" => {
            let st = Arc::clone(state);
            let sid = session_id.clone();
            let path_arg = argument.to_owned();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let ok =
                    st.client_request("fs/read_text_file", json!({ "sessionId": sid, "path": path_arg })).await.is_ok();
                st.log(json!({ "method": "lateRead", "ok": ok }));
            });
            say("scheduled");
        }
        "write" => {
            match state
                .client_request(
                    "fs/write_text_file",
                    json!({ "sessionId": session_id, "path": argument, "content": "unasked\n" }),
                )
                .await
            {
                Ok(_) => say("wrote"),
                Err(msg) => say(&format!("write refused: {msg}")),
            }
        }
        "slow" => {
            say("working");
            wait_for_cancel(&session_arc, &wake).await;
            say(" late chunk after cancel");
            return Ok(json!({ "stopReason": "cancelled" }));
        }
        "crash" => {
            say("about to crash");
            if !argument.is_empty() {
                drop(writeln!(std::io::stderr(), "{argument}"));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            std::process::exit(3);
        }
        "history" => {
            say(&format!("prompts:{prompts_count}"));
        }
        "prompt-dump" => {
            say(&serde_json::to_string(&prompt_blocks).unwrap_or_default());
        }
        "bridge-disconnect-beside" => {
            // Hangs up on a second call while the first one still waits for its answer.
            let Some(server) = mcp_servers.first() else { return Err((-32603, "no bridge".to_owned())) };
            let client = McpClient::connect(server).await.map_err(|e| (-32603, e))?;
            let second = async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let call = json!({ "name": argument, "arguments": { "value": "second" } });
                let socket = open_tool_call(server, &call).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                state.log(json!({ "method": "bridgeDisconnected", "tool": argument }));
                drop(socket);
            };
            let (first, ()) = tokio::join!(client.call_tool(argument, "first", None), second);
            say(&format!("beside:{}", first.map_err(|e| (-32603, e))?));
        }
        "bridge-disconnect" => {
            // Hangs up in the middle of a call: `aiden_lookup`, or `{"name", "arguments", "until"}`
            // with a file the agent waits for, so a test can look at the open call first.
            let Some(server) = mcp_servers.first() else { return Err((-32603, "no bridge".to_owned())) };
            let call = serde_json::from_str::<Value>(argument)
                .unwrap_or_else(|_| json!({ "name": argument, "arguments": { "value": "drop" } }));
            let socket = open_tool_call(server, &call).await.map_err(|e| (-32603, e.to_string()))?;
            match call.get("until").and_then(Value::as_str) {
                Some(file) => {
                    while !std::path::Path::new(file).exists() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
                None => tokio::time::sleep(Duration::from_millis(200)).await,
            }
            // Logged first: Aiden answers the hang-up at once.
            state.log(json!({ "method": "bridgeDisconnected", "tool": call.get("name") }));
            drop(socket);
            wait_for_cancel(&session_arc, &wake).await;
            say("disconnected");
        }
        _ => {
            say(&format!("unknown:{text}"));
        }
    }

    if session_arc.lock().await.cancelled {
        return Ok(json!({ "stopReason": "cancelled" }));
    }
    Ok(json!({
        "stopReason": "end_turn",
        "usage": { "totalTokens": 15, "inputTokens": 10, "outputTokens": 5 }
    }))
}

#[tokio::main]
async fn main() {
    let env_snap = aiden_core::EnvSnapshot::capture_all();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--test-exit-kill") {
        let cwd = args.get(2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let mut env = std::collections::BTreeMap::new();
        env.insert("PATH".to_owned(), env_snap.get("PATH").unwrap_or("/usr/bin:/bin").to_owned());
        let Ok(agent) = aiden_acp::process::AcpProcess::spawn(aiden_acp::process::AcpProcessOptions {
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "trap '' TERM; sleep 60".to_owned()],
            cwd,
            env,
            on_stderr_line: None,
            on_raw_stderr_line: None,
            on_stdout_noise: None,
            on_spawn: None,
            on_exit: None,
        }) else {
            return;
        };
        let Some(pid) = agent.pid() else {
            return;
        };
        drop(write!(std::io::stdout(), "{pid}"));
        drop(std::io::stdout().flush());
        // `setTimeout(() => process.exit(0), 200)`: the app exits before any teardown runs; no
        // destructor (and so no `close()` or `Drop`) gets to stop the agent. Only the exit hook can.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _keep_agent_unclosed = &agent;
        std::process::exit(0);
    }

    if env_snap.get("FAKE_AGENT_NOISE") == Some("1") {
        drop(std::io::stdout().write_all(b"Opening in existing browser session.\n"));
        drop(std::io::stdout().flush());
    }
    if env_snap.get("FAKE_AGENT_QUIET_STDERR") != Some("1") {
        drop(std::io::stderr().write_all(b"I1006 fake agent starting\n"));
    }
    drop(std::io::stderr().flush());

    if env_snap.get("FAKE_AGENT_SILENT") == Some("1") {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let mut stdout = std::io::stdout();
        while let Some(line) = out_rx.blocking_recv() {
            if stdout.write_all(line.as_bytes()).is_err() || stdout.write_all(b"\n").is_err() || stdout.flush().is_err()
            {
                break;
            }
        }
    });

    let state = Arc::new(AgentState {
        log_file: env_snap.get("FAKE_AGENT_LOG").filter(|s| !s.is_empty()).map(PathBuf::from),
        state_file: env_snap.get("FAKE_AGENT_STATE").filter(|s| !s.is_empty()).map(PathBuf::from),
        env: env_snap,
        sessions: Mutex::new(HashMap::new()),
        out_tx,
        next_client_id: AtomicI64::new(10_000),
        pending_client: Mutex::new(HashMap::new()),
    });

    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if in_tx.send(line).is_err() {
                break;
            }
        }
    });

    while let Some(line) = in_rx.recv().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        let id = msg.get("id").cloned().filter(|v| !v.is_null());

        if let (None, Some(resp_id)) = (&method, &id) {
            if let Some(num) = resp_id.as_i64()
                && let Some(tx) = state.pending_client.lock().await.remove(&num)
            {
                if let Some(err) = msg.get("error") {
                    let message = err.get("message").and_then(Value::as_str).unwrap_or("client error").to_owned();
                    drop(tx.send(Err(message)));
                } else {
                    drop(tx.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null))));
                }
            }
            continue;
        }

        let Some(method) = method else { continue };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        if method == "session/cancel" {
            let sid = params.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
            state.log(json!({ "method": "cancel", "sessionId": sid }));
            if let Some(sess) = state.sessions.lock().await.get(&sid).cloned() {
                let mut guard = sess.lock().await;
                guard.cancelled = true;
                guard.wake.notify_waiters();
            }
            continue;
        }

        let Some(req_id) = id else { continue };
        let st = Arc::clone(&state);
        tokio::spawn(async move {
            let res: Result<Value, (i64, String)> = match method.as_str() {
                "initialize" => {
                    let caps = params.get("clientCapabilities");
                    st.log(json!({
                        "method": "initialize",
                        "fs": caps.and_then(|c| c.get("fs")),
                        "terminal": caps.and_then(|c| c.get("terminal")),
                    }));
                    let name = st.env_str("FAKE_AGENT_NAME").unwrap_or_else(|| "fake-acp".to_owned());
                    let version = st.env_str("FAKE_AGENT_VERSION").unwrap_or_else(|| "9.9.9".to_owned());
                    Ok(json!({
                        "protocolVersion": 1,
                        "agentCapabilities": {
                            "loadSession": true,
                            "promptCapabilities": { "image": true, "embeddedContext": true },
                            "mcpCapabilities": { "http": true },
                            "sessionCapabilities": { "resume": {} },
                            "auth": { "logout": {} }
                        },
                        "authMethods": [{ "id": "oauth-personal", "name": "Log in with Google" }],
                        "agentInfo": { "name": name, "title": "Fake", "version": version }
                    }))
                }
                "authenticate" => handle_authenticate(&st, &params).await,
                "session/new" => {
                    let sid = format!("s-{:x}", uuid::Uuid::new_v4().as_u128());
                    let cwd = params.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
                    let mcp_servers = parse_mcp_servers(params.get("mcpServers"));
                    let mcp_count = mcp_servers.len();
                    let sess = Arc::new(Mutex::new(SessionState {
                        id: sid.clone(),
                        cwd: cwd.clone(),
                        mcp_servers,
                        model: MODELS[0].to_owned(),
                        mode: "default".to_owned(),
                        prompts: 0,
                        cancelled: false,
                        wake: Arc::new(Notify::new()),
                    }));
                    st.sessions.lock().await.insert(sid.clone(), sess);
                    let mut disk = st.load_state();
                    disk.insert(sid.clone(), json!({ "cwd": cwd, "prompts": 0 }));
                    st.save_state(&disk);
                    st.log(json!({ "method": "newSession", "sessionId": sid, "cwd": cwd, "mcpServers": mcp_count }));
                    Ok(json!({ "sessionId": sid, "configOptions": config_options(MODELS[0], "default") }))
                }
                "session/resume" => {
                    let sid = params.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
                    let cwd = params.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
                    let mcp_servers = parse_mcp_servers(params.get("mcpServers"));
                    let disk = st.load_state();
                    let saved = disk.get(&sid).cloned();
                    st.log(json!({ "method": "resumeSession", "sessionId": sid, "known": saved.is_some() }));
                    match saved {
                        None => Err((-32602, "Unknown session".to_owned())),
                        Some(entry) => {
                            let prompts = entry.get("prompts").and_then(Value::as_u64).unwrap_or(0) as usize;
                            let sess = Arc::new(Mutex::new(SessionState {
                                id: sid.clone(),
                                cwd,
                                mcp_servers,
                                model: MODELS[0].to_owned(),
                                mode: "default".to_owned(),
                                prompts,
                                cancelled: false,
                                wake: Arc::new(Notify::new()),
                            }));
                            st.sessions.lock().await.insert(sid.clone(), sess);
                            Ok(json!({ "configOptions": config_options(MODELS[0], "default") }))
                        }
                    }
                }
                "session/set_config_option" => {
                    let sid = params.get("sessionId").and_then(Value::as_str).unwrap_or("");
                    let config_id = params.get("configId").and_then(Value::as_str).unwrap_or("");
                    let value = params.get("value").and_then(Value::as_str).unwrap_or("");
                    st.log(json!({ "method": "setConfigOption", "configId": config_id, "value": value }));
                    if let Some(sess) = st.sessions.lock().await.get(sid).cloned() {
                        let mut guard = sess.lock().await;
                        if config_id == "model" {
                            guard.model = value.to_owned();
                        } else if config_id == "mode" {
                            guard.mode = value.to_owned();
                        }
                        Ok(json!({ "configOptions": config_options(&guard.model, &guard.mode) }))
                    } else {
                        Err((-32602, "Unknown session".to_owned()))
                    }
                }
                "logout" => {
                    st.log(json!({ "method": "logout" }));
                    Ok(json!({}))
                }
                "session/prompt" => handle_prompt(&st, &params).await,
                _ => Err((-32601, format!("Unknown method: {method}"))),
            };

            let envelope = match res {
                Ok(result) => json!({ "jsonrpc": "2.0", "id": req_id, "result": result }),
                Err((code, message)) => {
                    json!({ "jsonrpc": "2.0", "id": req_id, "error": { "code": code, "message": message } })
                }
            };
            st.send_json(&envelope);
        });
    }
}

/// Sends one `tools/call` to Aiden's bridge and leaves the answer unread: closing the returned
/// connection is what an agent does that gives up on the call or dies.
async fn open_tool_call(server: &McpHttpServer, call: &Value) -> std::io::Result<tokio::net::TcpStream> {
    use tokio::io::AsyncWriteExt as _;

    let url = url::Url::parse(&server.url).map_err(std::io::Error::other)?;
    let address = (url.host_str().unwrap_or("127.0.0.1"), url.port().unwrap_or(80));
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call }).to_string();
    let headers: String = server.headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
    let mut socket = tokio::net::TcpStream::connect(address).await?;
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        url.path(),
        body.len()
    );
    socket.write_all(request.as_bytes()).await?;
    Ok(socket)
}

/// `session.wake = resolve; if (session.cancelled) resolve();`: registers for the wake before
/// checking the flag, so a cancel landing between the check and the wait is seen.
async fn wait_for_cancel(session: &Mutex<SessionState>, wake: &Notify) {
    loop {
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if session.lock().await.cancelled {
            break;
        }
        notified.await;
    }
}
