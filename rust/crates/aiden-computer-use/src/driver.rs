//! Driver traits, bounded MCP framing, and fake/real `cua-driver` session/host abstractions
//! (`main/services/computer-use/session.ts` and `host.ts`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aiden_json::{Object, Value};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::contract::{CuaDriverError, CuaDriverToolInfo};
use crate::state_machine::TargetPlatform;

/// Maximum outgoing MCP client message size (1 MiB).
pub const CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES: usize = 1024 * 1024;
/// Maximum incoming MCP server message size (64 MiB).
pub const CUA_DRIVER_MAX_SERVER_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum readiness payload size from bridge fd 4 (64 KiB).
pub const CUA_DRIVER_MAX_READY_BYTES: usize = 64 * 1024;

/// Per-call options for [`CuaDriverSessionLike::call_tool`].
#[derive(Debug, Clone, Default)]
pub struct CuaDriverCallOptions {
    /// Optional cancellation token.
    pub cancel: Option<CancellationToken>,
    /// Optional call timeout.
    pub timeout: Option<Duration>,
}

/// An authenticated, active `cua-driver` session (`CuaDriverSessionLike`).
#[async_trait]
pub trait CuaDriverSessionLike: Send + Sync {
    /// Returns whether the session is currently ready.
    fn ready(&self) -> bool;
    /// Returns the validated tool catalog.
    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo>;
    /// Returns whether `tool` advertises `capability`.
    fn supports(&self, tool: &str, capability: &str) -> bool {
        self.tool_catalog().get(tool).is_some_and(|info| info.capabilities.contains(capability))
    }
    /// The system this driver controls, when the session knows it. `None` leaves the controller to
    /// read it from the catalog.
    fn platform(&self) -> Option<TargetPlatform> {
        None
    }
    /// Invokes a driver tool and returns the raw MCP `CallToolResult` JSON value.
    async fn call_tool(&self, name: &str, args: Object, options: CuaDriverCallOptions)
    -> Result<Value, CuaDriverError>;
    /// Closes the session and terminates its underlying driver process.
    async fn close(&self) -> Result<(), CuaDriverError>;
}

/// One generation- or probe-owned `cua-driver` host (`CuaDriverHostLike`).
#[async_trait]
pub trait CuaDriverHostLike: Send + Sync {
    /// Creates and connects a new authenticated driver session.
    async fn create_session(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError>;
    /// Shuts down all sessions and cleans up temporary runtime resources.
    async fn shutdown(&self) -> Result<(), CuaDriverError>;
}

/// Factory that constructs a new [`CuaDriverHostLike`] (`CuaDriverHostFactory`).
#[async_trait]
pub trait CuaDriverHostFactory: Send + Sync {
    /// Resolves and constructs a driver host.
    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError>;
}

/// Bounded newline-delimited MCP frame decoder (`BoundedMcpLineDecoder` in `session.ts`).
#[derive(Debug)]
pub struct BoundedMcpLineDecoder {
    maximum_message_bytes: usize,
    buf: Vec<u8>,
}

impl BoundedMcpLineDecoder {
    /// Creates a decoder rejecting any single line longer than `maximum_message_bytes`.
    pub fn new(maximum_message_bytes: usize) -> Result<Self, CuaDriverError> {
        if maximum_message_bytes == 0 {
            return Err(CuaDriverError::new("invalid_limit", "The MCP message limit must be a positive safe integer."));
        }
        Ok(Self { maximum_message_bytes, buf: Vec::new() })
    }

    /// Feeds `chunk` and emits each complete newline-terminated frame (stripping trailing `\r`).
    pub fn consume<F>(&mut self, chunk: &[u8], mut on_frame: F) -> Result<(), CuaDriverError>
    where
        F: FnMut(Vec<u8>),
    {
        let mut offset = 0;
        while offset < chunk.len() {
            let newline = chunk[offset..].iter().position(|&b| b == b'\n').map(|pos| offset + pos);
            let end = newline.unwrap_or(chunk.len());
            let fragment = &chunk[offset..end];
            if fragment.len() > self.maximum_message_bytes.saturating_sub(self.buf.len()) {
                self.reset();
                return Err(CuaDriverError::new(
                    "response_too_large",
                    "Computer Use returned an oversized MCP message.",
                ));
            }
            self.buf.extend_from_slice(fragment);
            let Some(nl) = newline else {
                return Ok(());
            };
            let mut frame = std::mem::take(&mut self.buf);
            if frame.last() == Some(&b'\r') {
                frame.pop();
            }
            on_frame(frame);
            offset = nl + 1;
        }
        Ok(())
    }

    /// Discards any buffered partial line.
    pub fn reset(&mut self) {
        self.buf.clear();
    }
}

/// Validates a raw bridge readiness payload (`readBridgeReady` in `host.ts`).
pub fn parse_bridge_ready_payload(input: &[u8]) -> Result<(), CuaDriverError> {
    if input.len() > CUA_DRIVER_MAX_READY_BYTES {
        return Err(CuaDriverError::new("bridge_invalid", "Computer Use returned too much startup data."));
    }
    let Some(newline) = input.iter().position(|&b| b == b'\n') else {
        return Err(CuaDriverError::new("bridge_invalid", "Computer Use returned invalid startup data."));
    };
    if input[newline + 1..].iter().any(|b| !matches!(b, b'\n' | b'\r' | b' ' | b'\t')) {
        return Err(CuaDriverError::new("bridge_invalid", "Computer Use returned invalid startup data."));
    }
    let line = std::str::from_utf8(&input[..newline])
        .map_err(|_| CuaDriverError::new("bridge_invalid", "Computer Use returned invalid startup data."))?;
    let value: Value = aiden_json::parse(line)
        .map_err(|_| CuaDriverError::new("bridge_invalid", "Computer Use returned invalid startup data."))?;
    let Some(obj) = value.as_object() else {
        return Err(CuaDriverError::new("bridge_invalid", "Computer Use returned invalid startup data."));
    };
    let valid_type = obj.get("type").and_then(Value::as_str) == Some("ready");
    let valid_ver = obj.get("protocolVersion").and_then(Value::as_f64) == Some(2.0);
    let no_extra = obj.iter().all(|(k, _)| k == "type" || k == "protocolVersion");
    if !valid_type || !valid_ver || !no_extra {
        return Err(CuaDriverError::new("bridge_invalid", "Computer Use returned invalid startup data."));
    }
    Ok(())
}

/// Rejects test-only host options in the production host (`CuaDriverHost` constructor check).
pub fn validate_production_host_options(raw_options: &Object) -> Result<(), CuaDriverError> {
    let broker_has_test =
        raw_options.get("broker").and_then(Value::as_object).is_some_and(|b| b.contains_key("testInvocation"));
    if raw_options.contains_key("hostBundleId")
        || raw_options.contains_key("testOnly")
        || raw_options.contains_key("verifyBridgeProcess")
        || broker_has_test
    {
        return Err(CuaDriverError::new(
            "broker_required",
            "Computer Use test hooks are unavailable in the production host.",
        ));
    }
    Ok(())
}

/// Validates a client outgoing MCP message size (`CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES`).
pub fn check_client_message_size(message: &Value) -> Result<String, CuaDriverError> {
    let line = aiden_json::to_string(message);
    if line.len() > CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES {
        return Err(CuaDriverError::new(
            "request_too_large",
            "Computer Use request exceeds the 1 MiB MCP message limit.",
        ));
    }
    Ok(line)
}
