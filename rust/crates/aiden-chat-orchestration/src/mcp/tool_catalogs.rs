//! How [`super::McpManager`] keeps each server's last complete tool listing
//! (`mcp-tool-catalog-cache.ts` and the catalog half of `mcp.ts`): in memory across idle closes and
//! transport loss, and in `mcp-tool-catalog-cache.json` across restarts. A listing is only served
//! for the configuration and OAuth grant that produced it, and a local command only while its launch
//! is still approved.

use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::config_lease::McpConfigurationLease;
use aiden_mcp::exposure::mcp_server_offers_tools;
use aiden_mcp::inventory::GuardedMcpInventory;
use aiden_mcp::secrets::has_plaintext_mcp_fields;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status_events::{McpLiveStatusRegistry, McpToolSummary};
use aiden_mcp::tool_catalog_cache::{
    MCP_TOOL_CATALOG_REFRESH_MS, McpRetainedCatalogs, McpToolCatalogCacheStore, McpToolCatalogEntry,
    McpToolCatalogLimits, is_mcp_server_catalog_cacheable, mcp_tool_catalog_fingerprint,
    sanitize_mcp_tool_catalog_entry,
};
use aiden_mcp_oauth::session::mcp_tool_catalog_oauth_marker;

use super::{BuiltTools, OAuthSlot, lock, tool_title};

/// The live listing a catalog was last recorded from, so an unchanged one is not checked again.
struct Recorded {
    fingerprint: String,
    /// The listing's identity ([`aiden_mcp::inventory::McpToolCallGuard::identity`]).
    listing: Arc<dyn Any + Send + Sync>,
    resources: bool,
    instructions: Option<String>,
    updated_at: i64,
    /// The listing is over a cache bound and is only ever offered live.
    uncacheable: bool,
}

#[derive(Default)]
struct State {
    retained: McpRetainedCatalogs,
    recorded: HashMap<String, Recorded>,
}

/// One live listing to keep.
pub(super) struct LiveListing<'a> {
    pub(super) server: &'a McpServer,
    pub(super) inventory: &'a GuardedMcpInventory,
    pub(super) resources: bool,
    pub(super) instructions: Option<String>,
}

/// The retained and persisted catalogs of one manager.
pub(super) struct McpToolCatalogs {
    store: McpToolCatalogCacheStore,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    approvals: Arc<McpStdioApprovalStore>,
    oauth: OAuthSlot,
    built: Arc<BuiltTools>,
    state: Mutex<State>,
}

impl McpToolCatalogs {
    pub(super) fn new(
        root: PathBuf,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        approvals: Arc<McpStdioApprovalStore>,
        oauth: OAuthSlot,
        built: Arc<BuiltTools>,
    ) -> Self {
        let store = McpToolCatalogCacheStore::new(
            root,
            Arc::clone(&now),
            McpToolCatalogLimits::default(),
            Some(Arc::new(|operation, server_id, message| {
                let of = server_id.map(|id| format!(" for \"{id}\"")).unwrap_or_default();
                eprintln!("aiden: MCP tool catalog cache {operation:?} failed{of}: {message}");
            })),
        );
        Self { store, now, approvals, oauth, built, state: Mutex::default() }
    }

    /// `resolveMcpOAuthCatalogMarker`: the current grant's non-secret identity; none when signed out
    /// or unreadable, which matches no catalog.
    fn oauth_marker(&self, server: &McpServer) -> Option<String> {
        if !server.oauth {
            return None;
        }
        let services = lock(&self.oauth).clone()?;
        mcp_tool_catalog_oauth_marker(&services.store().get(&server.id, &|| true).ok()?)
    }

    /// `resolveCachedCatalog`: the listing this exact configuration may be offered from without a
    /// connection. A local command needs its launch approval now, not when the listing was read.
    pub(super) fn resolve(&self, server: &McpServer) -> Option<Arc<McpToolCatalogEntry>> {
        if !is_mcp_server_catalog_cacheable(server) {
            return None;
        }
        if server.transport == McpTransport::Stdio
            && (has_plaintext_mcp_fields(server) || !self.approvals.is_approved_now(server))
        {
            self.forget_retained(&server.id);
            self.built.delete(&server.id);
            return None;
        }
        let marker = self.oauth_marker(server);
        if let Some(retained) = lock(&self.state).retained.get(server, marker.as_deref(), (self.now)()) {
            return Some(retained);
        }
        let ticket = self.store.ticket(&server.id);
        let persisted = self.store.get(server, marker.as_deref())?;
        let mut state = lock(&self.state);
        // An eviction since the read empties this under the same lock.
        if self.store.ticket(&server.id) != ticket {
            return None;
        }
        state.retained.set(&server.id, Arc::clone(&persisted));
        Some(persisted)
    }

    /// `recordLiveCatalog`: keep a complete live listing while `lease` and `is_current` still hold.
    /// One that breaks a cache bound evicts the older listing instead of standing in as a subset.
    pub(super) fn record(
        self: &Arc<Self>,
        listing: &LiveListing<'_>,
        lease: &McpConfigurationLease,
        is_current: &dyn Fn() -> bool,
    ) {
        let server = listing.server;
        let Some(fingerprint) = mcp_tool_catalog_fingerprint(server, self.oauth_marker(server).as_deref()) else {
            return;
        };
        let identity = listing.inventory.guard.identity();
        let now = (self.now)();
        // Taken before the currency check: an eviction after that check refuses the write.
        let ticket = self.store.ticket(&server.id);
        let entry = {
            let mut state = lock(&self.state);
            if lease.assert_current().is_err() || !is_current() {
                return;
            }
            if state.recorded.get(&server.id).is_some_and(|last| {
                last.fingerprint == fingerprint
                    && Arc::ptr_eq(&last.listing, &identity)
                    && last.resources == listing.resources
                    && last.instructions == listing.instructions
                    && (last.uncacheable || now - last.updated_at < MCP_TOOL_CATALOG_REFRESH_MS)
            }) {
                return;
            }
            let entry = sanitize_mcp_tool_catalog_entry(&McpToolCatalogEntry {
                fingerprint: fingerprint.clone(),
                updated_at: now,
                tools: listing.inventory.tools.clone(),
                resources: listing.resources,
                instructions: listing.instructions.clone(),
            })
            .map(Arc::new);
            let known = entry.as_ref().and_then(|entry| {
                state.retained.peek(&server.id, now).filter(|existing| {
                    existing.same_content(entry) && now - existing.updated_at < MCP_TOOL_CATALOG_REFRESH_MS
                })
            });
            state.recorded.insert(
                server.id.clone(),
                Recorded {
                    fingerprint,
                    listing: identity,
                    resources: listing.resources,
                    instructions: listing.instructions.clone(),
                    updated_at: known.as_ref().map_or(now, |existing| existing.updated_at),
                    uncacheable: entry.is_none(),
                },
            );
            if known.is_some() {
                return;
            }
            match &entry {
                Some(entry) => state.retained.set(&server.id, Arc::clone(entry)),
                None => state.retained.evict(&server.id),
            }
            entry
        };
        let Some(entry) = entry else {
            eprintln!(
                "aiden: skipped persisting the MCP tool catalog for \"{}\": inventory exceeded cache bounds.",
                server.id
            );
            self.store.evict(&server.id);
            return;
        };
        let catalogs = Arc::clone(self);
        let server_id = server.id.clone();
        let write = move || {
            if !catalogs.store.set(&server_id, &entry, ticket) {
                let mut state = lock(&catalogs.state);
                if state.recorded.get(&server_id).is_some_and(|last| last.updated_at == entry.updated_at) {
                    // The next live listing tries again.
                    state.recorded.remove(&server_id);
                }
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(write)),
            Err(_) => write(),
        }
    }

    fn forget_retained(&self, server_id: &str) {
        let mut state = lock(&self.state);
        state.retained.evict(server_id);
        state.recorded.remove(server_id);
    }

    /// `evictCatalog`: the server's configuration, credentials or connection were superseded.
    pub(super) fn evict(&self, server_id: &str) {
        self.store.evict(server_id);
        self.forget_retained(server_id);
    }

    /// Reset connections: every catalog, on disk too.
    pub(super) fn evict_all(&self) {
        self.store.evict_all();
        self.forget_all_retained();
    }

    /// Shutdown: nothing is kept in memory. The file stays for the next launch.
    pub(super) fn forget_all_retained(&self) {
        *lock(&self.state) = State::default();
    }

    /// `hydrateCatalogFromCache`: prune the file and show each enabled server's last-known tools.
    /// Reads two local files at most and connects to nothing.
    pub(super) fn hydrate(&self, servers: &[McpServer], status: &McpLiveStatusRegistry, closed: &AtomicBool) {
        self.store.load_and_prune();
        for server in servers {
            if closed.load(Ordering::SeqCst) {
                return;
            }
            if !server.enabled || !mcp_server_offers_tools(Some(server.exposure)) {
                continue;
            }
            let Some(entry) = self.resolve(server) else { continue };
            let public = public_tool_summaries(server, &entry.tools);
            status.hydrate(&server.id, public.len(), shows_resources(server, entry.resources), &public);
        }
    }
}

/// A Composio connection never shows its raw operations or resources.
pub(super) fn shows_resources(server: &McpServer, resources: bool) -> bool {
    resources && !aiden_composio::service_tool::is_composio_service_server(server)
}

/// `publicInventory`: the tools Settings may show for `server`. A Composio connection shows its one
/// service tool.
pub(super) fn public_tool_summaries(server: &McpServer, tools: &[Value]) -> Vec<McpToolSummary> {
    let named = || tools.iter().filter_map(|tool| Some((tool, tool.get("name").and_then(Value::as_str)?)));
    if aiden_composio::service_tool::is_composio_service_server(server) {
        if named().next().is_none() {
            return Vec::new();
        }
        let descriptor = aiden_composio::service_tool::composio_service_tool_descriptor();
        return vec![McpToolSummary {
            name: descriptor.name,
            title: descriptor.annotations.and_then(|annotations| annotations.title),
            read_only: None,
        }];
    }
    named()
        .map(|(tool, name)| {
            let declared = aiden_approvals::tool_classes::declared_read_only_hint(tool.get("annotations"));
            let read_only = declared.map(|hint| {
                hint && aiden_approvals::tool_classes::connector_tool_effect(name, Some(hint))
                    == aiden_approvals::tool_classes::ConnectorToolEffect::Read
            });
            McpToolSummary { name: name.to_owned(), title: tool_title(tool).map(str::to_owned), read_only }
        })
        .collect()
}
