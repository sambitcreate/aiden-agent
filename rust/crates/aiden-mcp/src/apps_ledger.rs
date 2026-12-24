//! Hands an MCP tool call that declared an app from the MCP tool (which knows the server and can
//! read its resource) to the chat's MCP Apps extension (`main/services/mcp-apps-ledger.ts`).
//!
//! The tool returns a random 256-bit hex capture token in its result's `details["mcpAppCapture"]`,
//! and the extension takes the capture once by that token. Unread entries expire after 2 minutes
//! or when the 64-entry cap evicts the oldest entry.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use aiden_shared::mcp_apps::McpAppToolInfo;
use indexmap::IndexMap;
use serde_json::{Map, Value};

/// The `details` key of an MCP tool result that declared an app (`MCP_APP_CAPTURE_DETAIL`).
pub const MCP_APP_CAPTURE_DETAIL: &str = "mcpAppCapture";

const CAPTURE_TTL_MS: u64 = 2 * 60_000;
const MAX_CAPTURES: usize = 64;

/// Async resource-read callback bound to the same MCP connection that ran the tool call.
pub type ReadAppResourceFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> + Send + Sync>;

/// One captured MCP tool call awaiting presentation as an MCP App (`McpAppCallCapture`).
#[derive(Clone)]
pub struct McpAppCallCapture {
    /// Connector id.
    pub server_id: String,
    /// Connector display name.
    pub server_name: String,
    /// `ui://` resource URI declared on the tool.
    pub resource_uri: String,
    /// Tool metadata.
    pub tool: McpAppToolInfo,
    /// Raw tool arguments.
    pub args: Map<String, Value>,
    /// Raw `tools/call` result before Aiden shapes it for the model.
    pub result: Value,
    /// Reads the `ui://` resource on the connection that executed the call.
    pub read_resource: ReadAppResourceFn,
}

struct CaptureEntry {
    capture: McpAppCallCapture,
    expires_at: u64,
}

fn ledger() -> &'static Mutex<IndexMap<String, CaptureEntry>> {
    static LEDGER: OnceLock<Mutex<IndexMap<String, CaptureEntry>>> = OnceLock::new();
    LEDGER.get_or_init(|| Mutex::new(IndexMap::new()))
}

fn now_ms() -> u64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()).max(0) as u64
}

fn random_token_64_hex() -> String {
    let a = uuid::Uuid::new_v4().as_bytes().to_owned();
    let b = uuid::Uuid::new_v4().as_bytes().to_owned();
    let mut out = String::with_capacity(64);
    for byte in a.into_iter().chain(b) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn prune(map: &mut IndexMap<String, CaptureEntry>, now: u64) {
    map.retain(|_, entry| entry.expires_at > now);
}

fn is_token(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Keep a capture and return the 64-hex token to place in `details["mcpAppCapture"]`
/// (`recordMcpAppCall`).
pub fn record_mcp_app_call(capture: McpAppCallCapture) -> String {
    record_mcp_app_call_at(capture, now_ms())
}

/// Deterministic-clock variant of [`record_mcp_app_call`] for tests.
pub fn record_mcp_app_call_at(capture: McpAppCallCapture, now: u64) -> String {
    let mut map = ledger().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    prune(&mut map, now);
    while map.len() >= MAX_CAPTURES {
        map.shift_remove_index(0);
    }
    let token = random_token_64_hex();
    map.insert(token.clone(), CaptureEntry { capture, expires_at: now.saturating_add(CAPTURE_TTL_MS) });
    token
}

/// Extract the capture token from a finished tool result's `details` (`mcpAppCaptureToken`).
pub fn mcp_app_capture_token(details: Option<&Value>) -> Option<String> {
    let token = details?.as_object()?.get(MCP_APP_CAPTURE_DETAIL)?.as_str()?;
    is_token(token).then(|| token.to_owned())
}

/// Take a capture by its token, once (`takeMcpAppCall`).
pub fn take_mcp_app_call(token: &str) -> Option<McpAppCallCapture> {
    take_mcp_app_call_at(token, now_ms())
}

/// Deterministic-clock variant of [`take_mcp_app_call`] for tests.
pub fn take_mcp_app_call_at(token: &str, now: u64) -> Option<McpAppCallCapture> {
    let mut map = ledger().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    prune(&mut map, now);
    map.shift_remove(token).map(|entry| entry.capture)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_capture(name: &str) -> McpAppCallCapture {
        McpAppCallCapture {
            server_id: "srv-1".to_owned(),
            server_name: "Demo".to_owned(),
            resource_uri: "ui://demo/view".to_owned(),
            tool: McpAppToolInfo { name: name.to_owned(), title: None, description: None, input_schema: None },
            args: Map::new(),
            result: serde_json::json!({ "content": [] }),
            read_resource: Arc::new(|| Box::pin(async { Ok(serde_json::json!({ "contents": [] })) })),
        }
    }

    #[test]
    fn ledger_token_is_single_use_and_expires_after_ttl() {
        let token = record_mcp_app_call_at(sample_capture("show"), 1_000);
        assert_eq!(mcp_app_capture_token(Some(&serde_json::json!({ "mcpAppCapture": token }))), Some(token.clone()));
        assert!(take_mcp_app_call_at(&token, 1_000 + CAPTURE_TTL_MS).is_none());

        let token2 = record_mcp_app_call_at(sample_capture("show2"), 5_000);
        let taken = take_mcp_app_call_at(&token2, 5_500).expect("first take succeeds");
        assert_eq!(taken.tool.name, "show2");
        assert!(take_mcp_app_call_at(&token2, 5_500).is_none(), "second take must return None");
    }
}
