//! port-of: main/services/subagents/subagent-mcp-inventory-core.test.ts

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagent_tools::mcp::inventory_core::{
    InventoryCacheLookup, SUBAGENT_MCP_FAILURE_BACKOFF_INITIAL_MS, SUBAGENT_MCP_INVENTORY_CACHE_TTL_MS,
    SubagentMcpInventoryCache, SubagentMcpInventoryCoreDependencies, resolve_bounded_subagent_mcp_inventory,
};
use aiden_subagent_tools::mcp::read::{
    FenceFn, SubagentMcpClientPort, SubagentMcpReadError, SubagentMcpReadHost, SubagentMcpRemoteTool,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

struct FakeClient {
    rev: String,
    tools: Vec<SubagentMcpRemoteTool>,
    delay_ms: u64,
}

#[async_trait]
impl SubagentMcpClientPort for FakeClient {
    fn credential_revision(&self) -> &str {
        &self.rev
    }
    async fn credential_revision_is_current(&self, _signal: &CancellationToken) -> Result<bool, String> {
        Ok(true)
    }
    fn redact_credential_text(&self, text: &str) -> String {
        text.to_owned()
    }
    async fn list_tools(&self, signal: &CancellationToken) -> Result<Vec<SubagentMcpRemoteTool>, String> {
        if self.delay_ms > 0 {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(self.delay_ms)) => {}
                () = signal.cancelled() => return Err("cancelled".to_owned()),
            }
        }
        Ok(self.tools.clone())
    }
    async fn call_tool(
        &self,
        _tool_name: &str,
        _args: Object,
        _signal: &CancellationToken,
        _before_effect: Option<FenceFn>,
        _before_retry: Option<FenceFn>,
    ) -> Result<Value, String> {
        Ok(json!({ "content": [] }))
    }
}

struct FakeHost {
    connections: Arc<AtomicUsize>,
    rev: Arc<Mutex<String>>,
    tools_by_server: Arc<Mutex<std::collections::HashMap<String, (Vec<SubagentMcpRemoteTool>, u64)>>>,
}

#[async_trait]
impl SubagentMcpReadHost for FakeHost {
    async fn resolve_server(&self, _server_id: &str, _signal: &CancellationToken) -> Result<Option<McpServer>, String> {
        Ok(None)
    }
    async fn with_client_boxed(
        &self,
        server: &McpServer,
        _signal: &CancellationToken,
        operation: Box<
            dyn FnOnce(
                    Arc<dyn SubagentMcpClientPort>,
                )
                    -> Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, SubagentMcpReadError>> + Send>>
                + Send,
        >,
    ) -> Result<Box<dyn Any + Send>, SubagentMcpReadError> {
        self.connections.fetch_add(1, Ordering::SeqCst);
        let rev = self.rev.lock().unwrap().clone();
        let (tools, delay_ms) = self.tools_by_server.lock().unwrap().get(&server.id).cloned().unwrap_or_default();
        let client: Arc<dyn SubagentMcpClientPort> = Arc::new(FakeClient { rev, tools, delay_ms });
        operation(client).await
    }
}

fn http_server(id: &str) -> McpServer {
    McpServer {
        id: id.to_owned(),
        name: id.to_owned(),
        transport: McpTransport::Http,
        url: Some(format!("https://{id}.example.com/mcp")),
        enabled: true,
        exposure: McpExposure::Direct,
        ..McpServer::default()
    }
}

fn read_tool(name: &str) -> SubagentMcpRemoteTool {
    SubagentMcpRemoteTool {
        name: name.to_owned(),
        description: None,
        input_schema: Some(json!({ "type": "object", "properties": {} })),
        output_schema: None,
        annotations: Some(json!({ "readOnlyHint": true })),
        execution: None,
    }
}

/// ts: credential-aware inventory cache avoids repeat connections and invalidates on rotation
#[tokio::test]
async fn credential_aware_inventory_cache_avoids_repeat_connections_and_invalidates_on_rotation() {
    let rev = Arc::new(Mutex::new("a".repeat(64)));
    let connections = Arc::new(AtomicUsize::new(0));
    let mut map = std::collections::HashMap::new();
    map.insert("srv-1".to_owned(), (vec![read_tool("search")], 0));
    let host = Arc::new(FakeHost {
        connections: Arc::clone(&connections),
        rev: Arc::clone(&rev),
        tools_by_server: Arc::new(Mutex::new(map)),
    });
    let cache = Arc::new(Mutex::new(SubagentMcpInventoryCache::new()));
    let clock = Arc::new(AtomicI64::new(10_000));
    let sig = CancellationToken::new();

    let run = || {
        let rev_c = Arc::clone(&rev);
        let clock_c = Arc::clone(&clock);
        let host_c: Arc<dyn SubagentMcpReadHost> = Arc::clone(&host) as Arc<dyn SubagentMcpReadHost>;
        let cache_c = Arc::clone(&cache);
        let sig_c = sig.clone();
        async move {
            resolve_bounded_subagent_mcp_inventory(
                &sig_c,
                SubagentMcpInventoryCoreDependencies {
                    list_servers: Arc::new(|| Box::pin(async { Ok(vec![http_server("srv-1")]) })),
                    host: host_c,
                    resolve_credential_revision: Arc::new(move |_, _| {
                        let r = rev_c.lock().unwrap().clone();
                        Box::pin(async move { Ok(r) })
                    }),
                    cache: cache_c,
                    now: Some(Arc::new(move || clock_c.load(Ordering::SeqCst))),
                    discovery_deadline_ms: Some(1_000),
                    bypass_cache: false,
                    workspace: aiden_mcp::assistant::McpWorkspace::default(),
                },
            )
            .await
            .unwrap()
        }
    };

    let first = run().await;
    assert_eq!(first.len(), 1);
    assert_eq!(connections.load(Ordering::SeqCst), 1);

    let second = run().await;
    assert_eq!(second.len(), 1);
    assert_eq!(connections.load(Ordering::SeqCst), 1);

    // Rotate credential revision -> cache misses and reconnects.
    *rev.lock().unwrap() = "b".repeat(64);
    let third = run().await;
    assert_eq!(third.len(), 1);
    assert_eq!(connections.load(Ordering::SeqCst), 2);
}

/// ts: discovery returns completed servers at one aggregate deadline and skips stdio
#[tokio::test]
async fn discovery_returns_completed_servers_at_one_aggregate_deadline_and_skips_stdio() {
    let rev = Arc::new(Mutex::new("a".repeat(64)));
    let connections = Arc::new(AtomicUsize::new(0));
    let mut map = std::collections::HashMap::new();
    map.insert("fast".to_owned(), (vec![read_tool("quick")], 0));
    map.insert("slow".to_owned(), (vec![read_tool("hang")], 500));
    let host = Arc::new(FakeHost {
        connections: Arc::clone(&connections),
        rev: Arc::clone(&rev),
        tools_by_server: Arc::new(Mutex::new(map)),
    });
    let cache = Arc::new(Mutex::new(SubagentMcpInventoryCache::new()));
    let mut stdio = http_server("local-stdio");
    stdio.transport = McpTransport::Stdio;
    let servers = vec![http_server("fast"), http_server("slow"), stdio];
    let sig = CancellationToken::new();

    let result = resolve_bounded_subagent_mcp_inventory(
        &sig,
        SubagentMcpInventoryCoreDependencies {
            list_servers: Arc::new(move || {
                let s = servers.clone();
                Box::pin(async move { Ok(s) })
            }),
            host: host as Arc<dyn SubagentMcpReadHost>,
            resolve_credential_revision: Arc::new(move |_, _| {
                let r = rev.lock().unwrap().clone();
                Box::pin(async move { Ok(r) })
            }),
            cache,
            now: Some(Arc::new(|| 10_000)),
            discovery_deadline_ms: Some(60),
            bypass_cache: false,
            workspace: aiden_mcp::assistant::McpWorkspace::default(),
        },
    )
    .await
    .unwrap();

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].server_id, "fast");
}

/// ts: configuration loading shares the aggregate deadline
#[tokio::test]
async fn configuration_loading_shares_the_aggregate_deadline() {
    let host = Arc::new(FakeHost {
        connections: Arc::new(AtomicUsize::new(0)),
        rev: Arc::new(Mutex::new("a".repeat(64))),
        tools_by_server: Arc::new(Mutex::new(std::collections::HashMap::new())),
    });
    let sig = CancellationToken::new();
    let result = resolve_bounded_subagent_mcp_inventory(
        &sig,
        SubagentMcpInventoryCoreDependencies {
            list_servers: Arc::new(|| {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Ok(vec![http_server("never")])
                })
            }),
            host: host as Arc<dyn SubagentMcpReadHost>,
            resolve_credential_revision: Arc::new(|_, _| Box::pin(async { Ok("a".repeat(64)) })),
            cache: Arc::new(Mutex::new(SubagentMcpInventoryCache::new())),
            now: Some(Arc::new(|| 10_000)),
            discovery_deadline_ms: Some(40),
            bypass_cache: false,
            workspace: aiden_mcp::assistant::McpWorkspace::default(),
        },
    )
    .await
    .unwrap();
    assert!(result.is_empty());
}

/// ts: negative discovery cache advances exponential backoff across retries
#[test]
fn negative_discovery_cache_advances_exponential_backoff_across_retries() {
    let mut cache = SubagentMcpInventoryCache::new();
    let fp = "a".repeat(64);
    cache.set_failure("s1", &fp, 1_000);
    assert_eq!(
        cache.get("s1", &fp, 1_000 + SUBAGENT_MCP_FAILURE_BACKOFF_INITIAL_MS - 1),
        InventoryCacheLookup::FailedBackoff
    );
    assert_eq!(cache.get("s1", &fp, 1_000 + SUBAGENT_MCP_FAILURE_BACKOFF_INITIAL_MS), InventoryCacheLookup::Miss);

    // Second failure doubles backoff to 60s.
    cache.set_failure("s1", &fp, 1_000 + SUBAGENT_MCP_FAILURE_BACKOFF_INITIAL_MS);
    assert_eq!(
        cache.get("s1", &fp, 1_000 + SUBAGENT_MCP_FAILURE_BACKOFF_INITIAL_MS * 3 - 1),
        InventoryCacheLookup::FailedBackoff
    );
    // Repeated failures cap at TTL.
    for i in 0..10 {
        cache.set_failure("s1", &fp, 1_000 + i * 1_000_000);
    }
    assert_eq!(
        cache.get("s1", &fp, 1_000 + 9 * 1_000_000 + SUBAGENT_MCP_INVENTORY_CACHE_TTL_MS - 1),
        InventoryCacheLookup::FailedBackoff
    );
    assert_eq!(
        cache.get("s1", &fp, 1_000 + 9 * 1_000_000 + SUBAGENT_MCP_INVENTORY_CACHE_TTL_MS),
        InventoryCacheLookup::Miss
    );
}

/// ts: child inventories omit servers switched off for the model and their hidden tools
#[tokio::test]
async fn child_inventories_omit_servers_switched_off_for_the_model_and_their_hidden_tools() {
    let rev = Arc::new(Mutex::new("a".repeat(64)));
    let mut map = std::collections::HashMap::new();
    map.insert("visible".to_owned(), (vec![read_tool("public_read"), read_tool("hidden_read")], 0));
    map.insert("off_server".to_owned(), (vec![read_tool("never_seen")], 0));
    let host = Arc::new(FakeHost {
        connections: Arc::new(AtomicUsize::new(0)),
        rev: Arc::clone(&rev),
        tools_by_server: Arc::new(Mutex::new(map)),
    });
    let mut vis = http_server("visible");
    vis.hidden_tools = vec!["hidden_read".to_owned()];
    let mut off = http_server("off_server");
    off.exposure = McpExposure::Hidden;
    let servers = vec![vis, off];
    let sig = CancellationToken::new();

    let result = resolve_bounded_subagent_mcp_inventory(
        &sig,
        SubagentMcpInventoryCoreDependencies {
            list_servers: Arc::new(move || {
                let s = servers.clone();
                Box::pin(async move { Ok(s) })
            }),
            host: host as Arc<dyn SubagentMcpReadHost>,
            resolve_credential_revision: Arc::new(move |_, _| {
                let r = rev.lock().unwrap().clone();
                Box::pin(async move { Ok(r) })
            }),
            cache: Arc::new(Mutex::new(SubagentMcpInventoryCache::new())),
            now: Some(Arc::new(|| 10_000)),
            discovery_deadline_ms: Some(1_000),
            bypass_cache: false,
            workspace: aiden_mcp::assistant::McpWorkspace::default(),
        },
    )
    .await
    .unwrap();

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].server_id, "visible");
    assert_eq!(result[0].tools.len(), 1);
    assert_eq!(result[0].tools[0].tool_name(), "public_read");
}
