//! `main/services/mcp-status.ts`: inspect only an initialized, still-owned client.

use std::sync::Arc;

use aiden_json::Value;

use crate::inventory::{McpCapabilitySource, McpToolInventoryOptions, list_mcp_tool_inventory, list_mcp_tool_page};
use crate::rpc::{AbortSignal, CallOptions, McpError, McpRequester};

/// `McpStatus`: the renderer's view of one connection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpStatusView {
    /// Whether the server answered discovery.
    pub connected: bool,
    /// Number of tools listed.
    pub tool_count: usize,
    /// Tool names in listing order.
    pub tools: Vec<String>,
    /// The capabilities captured at initialization (`serverCapabilities`; `None` is `null`).
    pub server_capabilities: Option<Value>,
    /// The discovery error, when `connected` is false.
    pub error: Option<String>,
    /// A tested draft's stored browser sign-in is usable (`authorized`).
    pub authorized: Option<bool>,
    /// A tested draft's stored sign-in has to be renewed (`needsSignIn`).
    pub needs_sign_in: Option<bool>,
    /// A browser sign-in is stored for the tested draft (`hasSession`).
    pub has_session: Option<bool>,
}

/// `inspectInitializedMcpStatus`: never consult another connection's cache.
pub async fn inspect_initialized_mcp_status<C>(
    client: &C,
    is_current: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<McpStatusView, McpError>
where
    C: McpRequester + McpCapabilitySource,
{
    let assert_current = {
        let is_current = is_current.clone();
        move || {
            if is_current() { Ok(()) } else { Err(McpError::io("The MCP connection was superseded.")) }
        }
    };
    assert_current()?;
    // Capture before discovery: a tools/list error must not erase initialization metadata.
    let capabilities = client.server_capabilities();
    let server_capabilities = capabilities.clone();
    let has_tools = capabilities.as_ref().is_some_and(|capabilities| capabilities.get("tools").is_some());
    let tools = if has_tools {
        let list_page = {
            let assert_current = assert_current.clone();
            Arc::new(move |cursor: Option<String>, _signal: AbortSignal| {
                let options = CallOptions::default();
                let page = list_mcp_tool_page(client, cursor, options, None, None);
                let assert_current = assert_current.clone();
                Box::pin(async move {
                    assert_current()?;
                    page.await
                }) as crate::rpc::McpFuture<'_, Result<crate::inventory::McpToolPage, McpError>>
            })
        };
        match list_mcp_tool_inventory(McpToolInventoryOptions {
            list_page,
            signal: None,
            assert_current: Arc::new(assert_current.clone()),
            limits: None,
        })
        .await
        {
            Ok(tools) => tools,
            Err(error) => {
                assert_current()?;
                return Ok(McpStatusView {
                    server_capabilities,
                    error: Some(error.message().to_owned()),
                    ..McpStatusView::default()
                });
            }
        }
    } else {
        Vec::new()
    };
    assert_current()?;
    let names = tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).map(str::to_owned).collect();
    Ok(McpStatusView {
        connected: true,
        tool_count: tools.len(),
        tools: names,
        server_capabilities,
        ..McpStatusView::default()
    })
}

/// `GenerationBoundConnectionAttempts`: the full port lives with the cache in [`crate::connection`].
pub use crate::connection::GenerationBoundConnectionAttempts;
