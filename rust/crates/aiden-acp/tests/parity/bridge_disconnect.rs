//! port-of: main/services/acp/runtime.test.ts
//!
//! v0.75's cases of `main/services/acp/infrastructure.test.ts` and `runtime.test.ts` for a bridged
//! tool call whose agent goes away before the answer.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_acp::mcp_bridge::{AcpMcpBridge, BridgeInvocation, McpBridgeHandler, McpCallToolResult};
use aiden_acp::protocol::McpServer;
use aiden_acp::runtime::AcpRuntimeOptions;
use aiden_pi_ai::{Content, Message, StopReason};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::runtime::{lookup_tools, make_harness, run_turn, tool_result_for};
use crate::support::{RecordingHost, assistant_text, user_message};

/// Answers `value: "now"` at once and leaves every other call open, counting those that begin and
/// those that are dropped before their answer.
#[derive(Default)]
struct SlowTool {
    begun: AtomicUsize,
    dropped: Arc<AtomicUsize>,
}

struct CountDrop(Arc<AtomicUsize>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl McpBridgeHandler for SlowTool {
    async fn on_call(&self, invocation: BridgeInvocation) -> McpCallToolResult {
        let open = CountDrop(Arc::clone(&self.dropped));
        self.begun.fetch_add(1, Ordering::SeqCst);
        if invocation.arguments.get("value").and_then(aiden_json::Value::as_str) != Some("now") {
            std::future::pending::<()>().await;
        }
        std::mem::forget(open);
        McpCallToolResult::text("ok")
    }
}

async fn wait_until(what: &str, ready: impl Fn() -> bool) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

struct BridgeClient {
    address: String,
    auth: String,
}

impl BridgeClient {
    fn new(server: &McpServer) -> Self {
        let McpServer::Http { url, headers, .. } = server;
        let url = url::Url::parse(url).unwrap();
        Self { address: format!("127.0.0.1:{}", url.port().unwrap()), auth: headers[0].value.clone() }
    }

    fn head(&self, length: usize) -> String {
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {}\r\nAccept: application/json, text/event-stream\r\nContent-Length: {length}\r\n\r\n",
            self.auth
        )
    }

    async fn send(&self, method: &str, params: Value) -> TcpStream {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
        let mut socket = TcpStream::connect(&self.address).await.unwrap();
        socket.write_all(format!("{}{body}", self.head(body.len())).as_bytes()).await.unwrap();
        socket
    }

    async fn call(&self, value: &str) -> TcpStream {
        self.send("tools/call", json!({ "name": "aiden_lookup", "arguments": { "value": value } })).await
    }
}

/// The status line and headers in lower case, and the JSON body.
async fn answer(mut socket: TcpStream) -> (String, Value) {
    let mut raw = Vec::new();
    loop {
        let mut chunk = [0u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        raw.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&raw);
        if let Some((head, body)) = text.split_once("\r\n\r\n")
            && let Ok(body) = serde_json::from_str(body)
        {
            return (head.to_lowercase(), body);
        }
        assert!(read > 0, "the bridge closed without an answer: {text}");
    }
}

// rust-only: main's "the tool bridge returns application/json responses and does not abort on normal completion"
#[tokio::test]
async fn the_tool_bridge_answers_in_json_and_drops_no_finished_call() {
    let tool = Arc::new(SlowTool::default());
    let bridge = AcpMcpBridge::new(&lookup_tools(), Arc::clone(&tool) as Arc<dyn McpBridgeHandler>);
    let client = BridgeClient::new(&bridge.start().await.unwrap());
    for socket in [
        client.send("initialize", json!({ "protocolVersion": "2025-03-26", "capabilities": {} })).await,
        client.send("tools/list", json!({})).await,
        client.call("now").await,
    ] {
        let (head, body) = answer(socket).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert!(head.contains("content-type: application/json"), "{head}");
        assert_eq!(body["jsonrpc"], "2.0");
        assert!(body.get("result").is_some(), "{body}");
    }
    assert_eq!(tool.begun.load(Ordering::SeqCst), 1);
    assert_eq!(tool.dropped.load(Ordering::SeqCst), 0);
    bridge.close().await;
}

// rust-only: main's "the tool bridge aborts onCall on client disconnect and ignores closed responses"
#[tokio::test]
async fn the_tool_bridge_drops_a_call_whose_client_closes_and_serves_the_next_one() {
    let tool = Arc::new(SlowTool::default());
    let bridge = AcpMcpBridge::new(&lookup_tools(), Arc::clone(&tool) as Arc<dyn McpBridgeHandler>);
    let client = BridgeClient::new(&bridge.start().await.unwrap());

    let socket = client.call("wait").await;
    wait_until("the call", || tool.begun.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(tool.dropped.load(Ordering::SeqCst), 0, "an open connection keeps its call");
    drop(socket);
    wait_until("the call to end", || tool.dropped.load(Ordering::SeqCst) == 1).await;

    // A client that closes only its sending side has gone as well, as Node's server reads it: the
    // rest of the connection is closed, so the client does not wait for an answer.
    let mut socket = client.call("wait").await;
    wait_until("the second call", || tool.begun.load(Ordering::SeqCst) == 2).await;
    socket.shutdown().await.unwrap();
    wait_until("the second call to end", || tool.dropped.load(Ordering::SeqCst) == 2).await;
    assert_eq!(socket.read(&mut [0u8; 16]).await.unwrap(), 0);

    // A connection dropped in the middle of its body.
    let mut socket = TcpStream::connect(&client.address).await.unwrap();
    socket.write_all(format!("{}{{\"jsonrpc\":\"2.0\"", client.head(128)).as_bytes()).await.unwrap();
    drop(socket);

    let (head, _) = answer(client.send("tools/list", json!({})).await).await;
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert_eq!(tool.begun.load(Ordering::SeqCst), 2);
    bridge.close().await;
}

// rust-only: main's "disconnecting a bridged tool call clears pendingTools, cancels the orphaned turn, and allows idle eviction"
#[tokio::test]
async fn an_agent_that_drops_its_tool_call_ends_the_turn_and_the_wait_for_approval() {
    let options =
        AcpRuntimeOptions { tool_timeout_ms: 60_000, idle_timeout_ms: 150, max_live_sessions: 1, ..Default::default() };
    let h = make_harness(None, None, options, None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let messages = vec![user_message("bridge-disconnect:aiden_lookup")];
    let first = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    let call = first.content.iter().find_map(|block| match block {
        Content::ToolCall(call) => Some(call.id.clone()),
        _ => None,
    });
    h.shared.wait_for(|e| e["method"] == "bridgeDisconnected").await;
    h.shared.wait_for(|e| e["method"] == "cancel").await;
    wait_until("the host to hear it", || !host.dropped_calls.lock().unwrap().is_empty()).await;
    assert_eq!(*host.dropped_calls.lock().unwrap(), Vec::from_iter(call));
    wait_until("the turn to settle", || h.runtime.snapshot().sessions.iter().all(|session| session.pending_tools == 0))
        .await;
    wait_until("the idle agent to stop", || h.runtime.live_count() == 0).await;
    h.runtime.close().await;
}

// rust-only: main's "a chat's next generation proceeds cleanly after a bridged tool call disconnects"
#[tokio::test]
async fn the_next_generation_starts_cleanly_after_a_dropped_tool_call() {
    let options = AcpRuntimeOptions { tool_timeout_ms: 60_000, ..Default::default() };
    let h = make_harness(None, None, options, None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let mut messages = vec![user_message("bridge-disconnect:aiden_lookup")];
    let first = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    h.shared.wait_for(|e| e["method"] == "bridgeDisconnected").await;
    h.shared.wait_for(|e| e["method"] == "cancel").await;
    let late = tool_result_for(&first, "late result");
    messages.extend([Message::Assistant(first), late, user_message("echo:recovered")]);
    let second = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(second.stop_reason, StopReason::Stop, "{:?}", second.error_message);
    assert_eq!(assistant_text(&second), "recovered");
    h.runtime.close().await;
}

/// A call the agent drops before Aiden showed it to the model leaves the turn alone.
#[tokio::test]
async fn a_call_dropped_before_it_was_announced_disappears_and_the_turn_goes_on() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let mut messages = vec![user_message("bridge-disconnect-beside:aiden_lookup")];
    let first = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    h.shared.wait_for(|e| e["method"] == "bridgeDisconnected").await;
    wait_until("only the first call to wait", || h.runtime.snapshot().sessions[0].pending_tools == 1).await;
    let result = tool_result_for(&first, "one");
    messages.extend([Message::Assistant(first), result]);
    let second = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(second.stop_reason, StopReason::Stop, "{:?}", second.error_message);
    assert_eq!(assistant_text(&second), "beside:one");
    assert!(host.dropped_calls.lock().unwrap().is_empty());
    assert!(!h.shared.entries().iter().any(|e| e["method"] == "cancel"));
    h.runtime.close().await;
}

/// An agent that ends its turn while Aiden's tool still waits leaves that call too.
#[tokio::test]
async fn a_turn_that_ends_with_an_open_tool_call_tells_the_host() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let messages = vec![user_message("bridge:aiden_lookup")];
    let first = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    assert!(host.dropped_calls.lock().unwrap().is_empty());
    h.runtime.close().await;
    assert_eq!(host.dropped_calls.lock().unwrap().len(), 1);
}
