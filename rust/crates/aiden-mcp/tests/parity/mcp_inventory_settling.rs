//! The shared inventory read under real threads, which main's single-threaded cache cannot meet.

use std::sync::Arc;

use aiden_mcp::inventory::{McpInventoryClient, McpToolInventoryCache};
use aiden_mcp::rpc::{McpError, McpFuture};

use crate::mcp_tool_inventory::FakeClient;

/// rust-only: the read runs on another worker thread; one that finished before its caller started
/// waiting lost its result, and the connector's listing never settled again
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_that_finishes_before_its_caller_waits_still_settles_the_listing() {
    let cache = Arc::new(McpToolInventoryCache::<String>::new(None, Arc::new(|| 0)));
    let read = Arc::new(|_assert: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>| {
        Box::pin(async { Ok("inventory".to_owned()) }) as McpFuture<'static, Result<String, McpError>>
    });
    for attempt in 0..20_000 {
        let client = FakeClient::new(aiden_json::json!({ "tools": { "listChanged": true } }));
        let dynamic: Arc<dyn McpInventoryClient> = client;
        cache.watch(&dynamic);
        // Awaited outside the worker threads, as the app's turns do, so the read runs beside it.
        let load = cache.load(&dynamic, read.clone(), None, false);
        let settled = tokio::time::timeout(std::time::Duration::from_secs(10), load).await;
        assert_eq!(settled.expect("listing never settled").unwrap(), "inventory", "attempt {attempt}");
        cache.forget(&dynamic);
    }
}
