//! Bounded credential-aware MCP inventory discovery with LRU caching and exponential backoff
//! (1:1 port of `main/services/subagents/subagent-mcp-inventory-core.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_mcp::assistant::McpWorkspace;
use aiden_mcp::exposure::{is_mcp_tool_hidden, mcp_server_offers_tools};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagents::authority_v2::{
    MAX_SUBAGENT_MCP_SCOPES, MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE, SubagentMcpScopeV2, SubagentMcpToolScopeV2,
};
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

use crate::mcp::read::{
    InspectedSubagentMcpServer, SubagentMcpReadHost, inspect_subagent_mcp_server, subagent_mcp_connection_fingerprint,
};

pub const SUBAGENT_MCP_DISCOVERY_DEADLINE_MS: u64 = 3_000;
pub const SUBAGENT_MCP_INVENTORY_CACHE_TTL_MS: i64 = 5 * 60_000;
pub const SUBAGENT_MCP_FAILURE_BACKOFF_INITIAL_MS: i64 = 30_000;
const MAX_CACHE_ENTRIES: usize = 32;

#[derive(Debug, Clone)]
struct CacheEntry {
    fingerprint: String,
    expires_at: i64,
    inspected: Option<InspectedSubagentMcpServer>,
    failures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryCacheLookup {
    Miss,
    FailedBackoff,
    Hit(InspectedSubagentMcpServer),
}

/// `SubagentMcpInventoryCache`.
#[derive(Debug, Default)]
pub struct SubagentMcpInventoryCache {
    entries: IndexMap<String, CacheEntry>,
}

impl SubagentMcpInventoryCache {
    pub fn new() -> Self {
        Self { entries: IndexMap::new() }
    }

    pub fn get(&mut self, server_id: &str, fingerprint: &str, now: i64) -> InventoryCacheLookup {
        let Some(entry) = self.entries.get(server_id).cloned() else {
            return InventoryCacheLookup::Miss;
        };
        if entry.fingerprint != fingerprint {
            self.entries.shift_remove(server_id);
            return InventoryCacheLookup::Miss;
        }
        if entry.expires_at <= now {
            if entry.inspected.is_some() {
                self.entries.shift_remove(server_id);
            }
            return InventoryCacheLookup::Miss;
        }
        // Refresh LRU position.
        self.entries.shift_remove(server_id);
        self.entries.insert(server_id.to_owned(), entry.clone());
        match entry.inspected {
            Some(insp) => InventoryCacheLookup::Hit(insp),
            None => InventoryCacheLookup::FailedBackoff,
        }
    }

    pub fn set(&mut self, inspected: InspectedSubagentMcpServer, now: i64, ttl_ms: Option<i64>) {
        let ttl = ttl_ms.unwrap_or(SUBAGENT_MCP_INVENTORY_CACHE_TTL_MS);
        self.entries.shift_remove(&inspected.server_id);
        while self.entries.len() >= MAX_CACHE_ENTRIES {
            self.entries.shift_remove_index(0);
        }
        let sid = inspected.server_id.clone();
        let fp = inspected.connection_fingerprint.clone();
        self.entries.insert(
            sid,
            CacheEntry { fingerprint: fp, expires_at: now + ttl, inspected: Some(inspected), failures: 0 },
        );
    }

    pub fn set_failure(&mut self, server_id: &str, fingerprint: &str, now: i64) {
        let failures = self
            .entries
            .get(server_id)
            .filter(|prev| prev.fingerprint == fingerprint)
            .map_or(1, |prev| prev.failures.saturating_add(1));
        let shift = failures.saturating_sub(1).min(20);
        let backoff = SUBAGENT_MCP_INVENTORY_CACHE_TTL_MS
            .min(SUBAGENT_MCP_FAILURE_BACKOFF_INITIAL_MS.saturating_mul(1i64 << shift));
        self.entries.shift_remove(server_id);
        while self.entries.len() >= MAX_CACHE_ENTRIES {
            self.entries.shift_remove_index(0);
        }
        self.entries.insert(
            server_id.to_owned(),
            CacheEntry { fingerprint: fingerprint.to_owned(), expires_at: now + backoff, inspected: None, failures },
        );
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

pub type ListServersFn =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Vec<McpServer>, String>> + Send>> + Send + Sync>;
pub type ResolveCredentialRevisionFn = Arc<
    dyn Fn(McpServer, CancellationToken) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync,
>;
pub type InventoryClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

pub struct SubagentMcpInventoryCoreDependencies {
    pub list_servers: ListServersFn,
    pub host: Arc<dyn SubagentMcpReadHost>,
    pub resolve_credential_revision: ResolveCredentialRevisionFn,
    pub cache: Arc<Mutex<SubagentMcpInventoryCache>>,
    pub now: Option<InventoryClockFn>,
    pub discovery_deadline_ms: Option<u64>,
    pub bypass_cache: bool,
    /// The workspace the inventory is for: what it switched off, and which servers it alone may use.
    pub workspace: McpWorkspace,
}

fn project_inventory(mut inspected: Vec<InspectedSubagentMcpServer>) -> Vec<SubagentMcpScopeV2> {
    inspected.sort_by(|a, b| a.server_id.cmp(&b.server_id));
    inspected.truncate(MAX_SUBAGENT_MCP_SCOPES);
    let mut scopes = Vec::new();
    for mut server in inspected {
        server.tools.sort_by(|a, b| a.tool_name().cmp(b.tool_name()));
        server.tools.truncate(MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE);
        if !server.tools.is_empty() {
            scopes.push(SubagentMcpScopeV2 {
                server_id: server.server_id,
                connection_fingerprint: server.connection_fingerprint,
                tools: server.tools,
            });
        }
    }
    scopes
}

/// `resolveBoundedSubagentMcpInventory`.
pub async fn resolve_bounded_subagent_mcp_inventory(
    parent_signal: &CancellationToken,
    deps: SubagentMcpInventoryCoreDependencies,
) -> Result<Vec<SubagentMcpScopeV2>, String> {
    if parent_signal.is_cancelled() {
        return Err("MCP inventory discovery cancelled.".to_owned());
    }
    let clock: InventoryClockFn = deps.now.unwrap_or_else(|| {
        let c = SystemClock::new();
        Arc::new(move || c.now_ms())
    });
    let deadline_ms = deps.discovery_deadline_ms.unwrap_or(SUBAGENT_MCP_DISCOVERY_DEADLINE_MS);
    if !(1..=30_000).contains(&deadline_ms) {
        return Err("Invalid subagent MCP discovery deadline.".to_owned());
    }
    let controller = parent_signal.child_token();
    let deadline = tokio::time::sleep(Duration::from_millis(deadline_ms));
    tokio::pin!(deadline);

    let servers_fut = (deps.list_servers)();
    tokio::pin!(servers_fut);

    let listed = tokio::select! {
        res = &mut servers_fut => res.unwrap_or_default(),
        () = &mut deadline => {
            controller.cancel();
            return Ok(Vec::new());
        }
        () = parent_signal.cancelled() => {
            controller.cancel();
            return Err("MCP inventory discovery cancelled.".to_owned());
        }
    };

    let servers: Vec<McpServer> = listed
        .into_iter()
        .filter(|s| {
            deps.workspace.offers(s)
                && s.enabled
                && s.transport != McpTransport::Stdio
                && s.auth_provider.is_none()
                && mcp_server_offers_tools(Some(s.exposure))
        })
        .take(MAX_SUBAGENT_MCP_SCOPES)
        .collect();

    let by_id: HashMap<String, McpServer> = servers.iter().map(|s| (s.id.clone(), s.clone())).collect();
    let completed = Arc::new(Mutex::new(Vec::<InspectedSubagentMcpServer>::new()));

    let mut handles = Vec::with_capacity(servers.len());
    for server in servers {
        let ctrl = controller.clone();
        let parent_sig = parent_signal.clone();
        let resolve_rev = Arc::clone(&deps.resolve_credential_revision);
        let host = Arc::clone(&deps.host);
        let cache = Arc::clone(&deps.cache);
        let clock_c = Arc::clone(&clock);
        let completed_c = Arc::clone(&completed);
        let bypass = deps.bypass_cache;

        handles.push(tokio::spawn(async move {
            let mut fingerprint: Option<String> = None;
            let result: Result<(), String> = async {
                let cred_rev = resolve_rev(server.clone(), ctrl.clone()).await?;
                let fp = subagent_mcp_connection_fingerprint(&server, &cred_rev).map_err(|e| e.message)?;
                fingerprint = Some(fp.clone());
                if !bypass {
                    let cached =
                        cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&server.id, &fp, clock_c());
                    match cached {
                        InventoryCacheLookup::FailedBackoff => return Ok(()),
                        InventoryCacheLookup::Hit(insp) => {
                            completed_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(insp);
                            return Ok(());
                        }
                        InventoryCacheLookup::Miss => {}
                    }
                }
                let inspected =
                    inspect_subagent_mcp_server(&server, host.as_ref(), &ctrl, None).await.map_err(|e| e.message)?;
                if ctrl.is_cancelled() {
                    return Err("MCP inventory discovery cancelled.".to_owned());
                }
                if inspected.connection_fingerprint != fp {
                    return Err("MCP credential revision changed during discovery.".to_owned());
                }
                cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).set(inspected.clone(), clock_c(), None);
                completed_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(inspected);
                Ok(())
            }
            .await;

            if result.is_err()
                && let Some(fp) = fingerprint
                && !parent_sig.is_cancelled()
            {
                cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).set_failure(&server.id, &fp, clock_c());
            }
        }));
    }

    let all_done = async {
        for h in handles {
            h.await.ok();
        }
    };
    tokio::pin!(all_done);

    tokio::select! {
        () = &mut all_done => {}
        () = &mut deadline => {
            controller.cancel();
        }
        () = parent_signal.cancelled() => {
            controller.cancel();
            return Err("MCP inventory discovery cancelled.".to_owned());
        }
    }
    controller.cancel();

    let collected = completed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let filtered: Vec<InspectedSubagentMcpServer> = collected
        .into_iter()
        .map(|mut insp| {
            if let Some(server) = by_id.get(&insp.server_id) {
                let offered: Vec<SubagentMcpToolScopeV2> = insp
                    .tools
                    .into_iter()
                    .filter(|t| !is_mcp_tool_hidden(Some(server.exposure), &server.hidden_tools, t.tool_name()))
                    .collect();
                insp.tools = offered;
            }
            insp
        })
        .collect();
    Ok(project_inventory(filtered))
}
