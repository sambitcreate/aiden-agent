//! The bounded tool inventory of one foreground Composio connection, read with the real
//! `aiden_mcp::inventory` paging inside this crate's connector scopes
//! (`main/services/mcp-tool-inventory.ts`).

use std::sync::Arc;
use std::time::Duration;

use aiden_json::Value;
pub use aiden_mcp::inventory::{COMPOSIO_WATCH_INVENTORY_LIMITS, McpToolInventoryLimits};
use aiden_mcp::inventory::{McpToolInventoryOptions, list_mcp_tool_inventory, list_mcp_tool_page};
use aiden_mcp::rpc::{CallOptions, McpError, McpRequester};

use crate::runtime_scope::{
    ForegroundLifetime, assert_bot_connector_metadata_renewal_current, bot_connector_foreground_lifetime, run_check,
};
use crate::util::AbortSignal;

/// A synchronous check of the connection a listing or a call belongs to.
pub(crate) type ConnectionCheck = Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>;

const LISTING_TIMEOUT: Duration = Duration::from_secs(30);
const PAGE_TIMEOUT_MS: u64 = 10_000;

async fn scopes_current(foreground: Option<&ForegroundLifetime>) -> Result<(), McpError> {
    assert_bot_connector_metadata_renewal_current().await.map_err(McpError::io)?;
    match foreground {
        Some(foreground) => run_check(&foreground.assert_current).await.map_err(McpError::io),
        None => Ok(()),
    }
}

/// `listMcpToolInventory` with `COMPOSIO_WATCH_INVENTORY_LIMITS`: one complete inventory, rechecked
/// before and after every page and bounded as a whole.
pub(crate) async fn list_composio_watch_inventory(
    client: &dyn McpRequester,
    signal: &AbortSignal,
    assert_current: ConnectionCheck,
) -> Result<Vec<Value>, McpError> {
    let foreground = bot_connector_foreground_lifetime();
    let mut signals = vec![signal.clone(), AbortSignal::timeout(LISTING_TIMEOUT)];
    signals.extend(foreground.as_ref().map(|lifetime| lifetime.signal.clone()));
    let abort = AbortSignal::any(&signals).for_mcp();
    let foreground = foreground.as_ref();
    list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page: Arc::new(move |cursor, signal| {
            Box::pin(async move {
                scopes_current(foreground).await?;
                signal.check()?;
                let options =
                    CallOptions { timeout_ms: Some(PAGE_TIMEOUT_MS), signal: Some(signal), ..CallOptions::default() };
                let max_bytes = Some(COMPOSIO_WATCH_INVENTORY_LIMITS.max_page_bytes);
                let page = list_mcp_tool_page(client, cursor, options, None, max_bytes).await?;
                scopes_current(foreground).await?;
                Ok(page)
            })
        }),
        signal: Some(abort.signal.clone()),
        assert_current,
        limits: Some(COMPOSIO_WATCH_INVENTORY_LIMITS),
    })
    .await
}
