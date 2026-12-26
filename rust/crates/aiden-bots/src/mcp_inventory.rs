//! Bot-owned MCP discovery, connection identity, and scope caching:
//! `main/services/bot-mcp-inventory.ts` and `main/services/bot-connector-inventory-scope.ts`.

#![allow(clippy::type_complexity)]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_composio::service_tool::{
    ComposioRemoteTool, is_composio_service_server, project_composio_service_inventory,
};
use aiden_core::{Clock, SystemClock};
use aiden_mcp::exposure::{is_mcp_tool_hidden, mcp_server_offers_tools};
use aiden_mcp_oauth::cleanup::mcp_authority_connection_snapshot;
use aiden_shared::js::locale_compare;
use aiden_subagent_tools::mcp::read::normalize_subagent_mcp_inventory_v2;
use serde_json::{Value, json};

use crate::capability::abort::BotAbortSignal;
use crate::capability::shared::bot_capability_facts_fingerprint;

/// Default discovery deadline (10s).
pub const BOT_MCP_DISCOVERY_DEADLINE_MS: i64 = 10_000;
/// Default scope TTL (60s).
pub const BOT_MCP_SCOPE_TTL_MS: i64 = 60_000;
/// Default grace window for stale scopes (5m).
pub const BOT_MCP_SCOPE_GRACE_MS: i64 = 5 * 60_000;
/// Initial failure backoff (30s).
pub const BOT_MCP_FAILURE_BACKOFF_MS: i64 = 30_000;
/// Maximum failure backoff (5m).
pub const BOT_MCP_FAILURE_BACKOFF_MAX_MS: i64 = 5 * 60_000;
/// Maximum Bot MCP connections (`BOT_CAPABILITY_LIMITS.connections`).
pub const BOT_MCP_CONNECTIONS_LIMIT: usize = 256;

thread_local! {
    static CONNECTOR_SCOPE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Currently active unattended watch connector scope, if any (`botConnectorInventoryServer`).
pub fn bot_connector_inventory_server() -> Option<String> {
    CONNECTOR_SCOPE.with(|cell| cell.borrow().clone())
}

/// Run `f` scoped to one connector server id (`withBotConnectorInventoryScope`).
/// Rejects switching to a different connector inside an already scoped call.
pub fn with_bot_connector_inventory_scope<T, F>(server_id: &str, f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String>,
{
    let prev = CONNECTOR_SCOPE.with(|cell| cell.borrow().clone());
    if let Some(ref existing) = prev
        && existing != server_id
    {
        return Err("Watch work cannot switch its selected connector.".to_owned());
    }
    CONNECTOR_SCOPE.with(|cell| *cell.borrow_mut() = Some(server_id.to_owned()));
    struct Reset(Option<String>);
    impl Drop for Reset {
        fn drop(&mut self) {
            CONNECTOR_SCOPE.with(|cell| *cell.borrow_mut() = self.0.take());
        }
    }
    let _reset = Reset(prev);
    f()
}

/// Returned watch admission wrapping `revalidate_before_effect` in the selected connector scope.
pub struct ScopedWatchAdmission {
    server_id: String,
    revalidate_fn: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    release_fn: Arc<dyn Fn() + Send + Sync>,
}

impl ScopedWatchAdmission {
    /// Revalidate before effect inside the selected connector scope.
    pub fn revalidate_before_effect(&self) -> Result<(), String> {
        with_bot_connector_inventory_scope(&self.server_id, || (self.revalidate_fn)())
    }

    /// Release the admission.
    pub fn release(&self) {
        (self.release_fn)();
    }
}

/// Admit watch work inside a connector scope and preserve that scope for later revalidations
/// (`admitWithBotConnectorInventoryScope`).
pub fn admit_with_bot_connector_inventory_scope<F>(server_id: &str, admit: F) -> Result<ScopedWatchAdmission, String>
where
    F: FnOnce() -> Result<(Arc<dyn Fn() -> Result<(), String> + Send + Sync>, Arc<dyn Fn() + Send + Sync>), String>,
{
    let (revalidate_fn, release_fn) = with_bot_connector_inventory_scope(server_id, admit)?;
    Ok(ScopedWatchAdmission { server_id: server_id.to_owned(), revalidate_fn, release_fn })
}

/// A configured MCP server (`McpServer`).
pub use aiden_mcp::server::McpServer as BotMcpServer;
/// One live `tools/list` entry (`SubagentMcpRemoteTool`).
pub use aiden_subagent_tools::mcp::read::SubagentMcpRemoteTool as BotMcpRemoteTool;
/// A verified scope (`SubagentMcpScopeV2`) and its tools.
pub use aiden_subagents::authority_v2::{SubagentMcpScopeV2 as BotMcpScope, SubagentMcpToolScopeV2 as BotMcpScopeTool};

/// Resolved connection identity (`BotMcpConnectionIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMcpConnectionIdentity {
    /// Server id.
    pub server_id: String,
    /// Durable connection fingerprint.
    pub connection_fingerprint: String,
}

/// Reconciled incarnation row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMcpIncarnationRow {
    /// Source server id.
    pub source_id: String,
    /// Resource incarnation token.
    pub resource_incarnation: String,
    /// Credential incarnation token.
    pub credential_incarnation: String,
}

/// Why a turn goes without a connector whose list of tools Aiden can't use.
pub const UNUSABLE_TOOL_LIST: &str = "Aiden couldn't use the list of tools it sent.";

/// Inspection failure kind (`BotMcpInspectionFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotMcpInspectionFailure {
    /// Inspection exceeded deadline.
    TimedOut,
    /// Inspection returned an error.
    Failed,
}

/// Failure report (`BotMcpInspectionFailureReport`).
#[derive(Debug, Clone, PartialEq)]
pub struct BotMcpInspectionFailureReport {
    /// Failing server.
    pub server: BotMcpServer,
    /// Failure kind.
    pub kind: BotMcpInspectionFailure,
    /// Error message.
    pub error: String,
    /// Whether the last good scope was kept.
    pub kept_last_good: bool,
}

/// Inspection errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotMcpInspectError {
    /// Timed out.
    #[error("Bot MCP server inspection deadline elapsed.")]
    Timeout,
    /// In failure backoff.
    #[error("Bot MCP server is unavailable; it is retried in the background.")]
    Backoff(BotMcpInspectionFailure),
    /// Aborted by caller signal.
    #[error("{0}")]
    Aborted(String),
    /// General inspection error.
    #[error("{0}")]
    Failed(String),
}

fn inspection_failure_kind(error: &BotMcpInspectError) -> BotMcpInspectionFailure {
    if matches!(error, BotMcpInspectError::Timeout) {
        BotMcpInspectionFailure::TimedOut
    } else {
        BotMcpInspectionFailure::Failed
    }
}

/// `projectComposioServiceInventory` over live descriptors.
pub fn project_bot_composio_inventory(server: &BotMcpServer, remote: &[BotMcpRemoteTool]) -> Vec<BotMcpRemoteTool> {
    if !is_composio_service_server(server) {
        return remote.to_vec();
    }
    // The projection reads only the names; it answers with Aiden's own descriptor or nothing.
    let named: Vec<ComposioRemoteTool> = remote
        .iter()
        .map(|tool| ComposioRemoteTool {
            name: tool.name.clone(),
            description: None,
            input_schema: None,
            output_schema: None,
            annotations: None,
            execution: None,
        })
        .collect();
    project_composio_service_inventory(server, &named).into_iter().map(composio_descriptor).collect()
}

/// A Composio descriptor as a live `tools/list` entry.
fn composio_descriptor(tool: ComposioRemoteTool) -> BotMcpRemoteTool {
    BotMcpRemoteTool {
        name: tool.name,
        description: tool.description,
        input_schema: tool.input_schema.map(aiden_json::Value::from),
        output_schema: tool.output_schema.map(aiden_json::Value::from),
        annotations: tool
            .annotations
            .and_then(|annotations| serde_json::to_value(annotations).ok())
            .map(aiden_json::Value::from),
        execution: tool.execution.map(aiden_json::Value::from),
    }
}

/// `composioServiceToolDescriptor` as a live `tools/list` entry.
pub fn bot_composio_service_descriptor() -> BotMcpRemoteTool {
    composio_descriptor(aiden_composio::service_tool::composio_service_tool_descriptor())
}

/// `projectScopeTools`.
fn project_scope_tools(remote: &[BotMcpRemoteTool]) -> Result<Vec<BotMcpScopeTool>, String> {
    normalize_subagent_mcp_inventory_v2(remote, &str::to_owned)
        .map(|tools| tools.into_iter().map(|tool| tool.scope).collect())
        .map_err(|error| error.message)
}

/// The connections a Bot may hold, in the order both resolvers use.
fn bot_servers(mut servers: Vec<BotMcpServer>) -> Vec<BotMcpServer> {
    // A Bot has no workspace, so a connector kept for some workspaces is never its own.
    servers
        .retain(|server| server.auth_provider.as_deref().unwrap_or_default().is_empty() && !server.is_workspace_only());
    servers.sort_by(|left, right| locale_compare(&left.id, &right.id));
    servers.truncate(BOT_MCP_CONNECTIONS_LIMIT);
    servers
}

/// Resolve durable Bot MCP connection identities (`resolveBotMcpConnectionIdentities`).
pub fn resolve_bot_mcp_connection_identities(
    signal: &BotAbortSignal,
    list_servers: &dyn Fn() -> Result<Vec<BotMcpServer>, String>,
    credential_signature: &dyn Fn(&BotMcpServer, &BotAbortSignal) -> Result<String, String>,
    reconcile_incarnations: &dyn Fn(&[(String, String)]) -> Result<Vec<BotMcpIncarnationRow>, String>,
) -> Result<Vec<BotMcpConnectionIdentity>, String> {
    if signal.aborted() {
        return Err(signal.reason());
    }
    let servers = bot_servers(list_servers()?);
    if signal.aborted() {
        return Err(signal.reason());
    }
    let mut pairs = Vec::with_capacity(servers.len());
    for s in &servers {
        let sig = credential_signature(s, signal)?;
        pairs.push((s.id.clone(), sig));
    }
    if signal.aborted() {
        return Err(signal.reason());
    }
    let incarnations = reconcile_incarnations(&pairs)?;
    if signal.aborted() {
        return Err(signal.reason());
    }
    let by_id: HashMap<String, BotMcpIncarnationRow> =
        incarnations.into_iter().map(|r| (r.source_id.clone(), r)).collect();
    let mut out = Vec::with_capacity(servers.len());
    for s in &servers {
        let Some(inc) = by_id.get(&s.id) else {
            return Err("Bot MCP incarnation was not resolved.".to_owned());
        };
        // Display name, description and the enabled flag are not authority: renaming a connection
        // keeps its grants; enablement is checked where it is used.
        let authority = serde_json::Value::from(&mcp_authority_connection_snapshot(s).to_value());
        out.push(BotMcpConnectionIdentity {
            server_id: s.id.clone(),
            connection_fingerprint: bot_capability_facts_fingerprint(&json!({
                "authority": authority,
                "resourceIncarnation": inc.resource_incarnation,
                "credentialIncarnation": inc.credential_incarnation,
            })),
        });
    }
    Ok(out)
}

/// Options for `BotMcpScopeCache`.
pub struct BotMcpScopeCacheOptions {
    /// TTL for fresh scope reuse (ms).
    pub ttl_ms: i64,
    /// Grace window for stale scope reuse (ms).
    pub grace_ms: i64,
    /// Per-inspection deadline (ms).
    pub inspection_deadline_ms: i64,
    /// Initial failure backoff (ms).
    pub failure_backoff_ms: i64,
    /// Maximum failure backoff (ms).
    pub failure_backoff_max_ms: i64,
    /// Monotonic clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Configuration generation counter.
    pub generation: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Optional background failure reporter.
    pub report_failure: Option<Arc<dyn Fn(BotMcpInspectionFailureReport) + Send + Sync>>,
}

impl Default for BotMcpScopeCacheOptions {
    fn default() -> Self {
        let clock = SystemClock::new();
        Self {
            ttl_ms: BOT_MCP_SCOPE_TTL_MS,
            grace_ms: BOT_MCP_SCOPE_GRACE_MS,
            inspection_deadline_ms: BOT_MCP_DISCOVERY_DEADLINE_MS,
            failure_backoff_ms: BOT_MCP_FAILURE_BACKOFF_MS,
            failure_backoff_max_ms: BOT_MCP_FAILURE_BACKOFF_MAX_MS,
            now: Arc::new(move || i64::try_from(clock.monotonic().as_millis()).unwrap_or(i64::MAX)),
            generation: Arc::new(|| 0),
            report_failure: None,
        }
    }
}

#[derive(Clone)]
struct ScopeCacheEntry {
    connection_fingerprint: String,
    generation: u64,
    verified_at: i64,
    tools: Vec<BotMcpScopeTool>,
}

#[derive(Clone)]
struct FailureRecord {
    connection_fingerprint: String,
    generation: u64,
    kind: BotMcpInspectionFailure,
    attempts: u32,
    retry_at: i64,
}

struct InFlight {
    done: Mutex<Option<Result<Vec<BotMcpScopeTool>, BotMcpInspectError>>>,
    cvar: Condvar,
}

impl InFlight {
    fn new() -> Arc<Self> {
        Arc::new(Self { done: Mutex::new(None), cvar: Condvar::new() })
    }

    fn complete(&self, res: Result<Vec<BotMcpScopeTool>, BotMcpInspectError>) {
        let mut g = self.done.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(res);
        self.cvar.notify_all();
    }

    fn wait_with_deadline(
        &self,
        deadline_ms: i64,
        signal: &BotAbortSignal,
    ) -> Result<Vec<BotMcpScopeTool>, BotMcpInspectError> {
        let clock = SystemClock::new();
        let deadline = Duration::from_millis(deadline_ms.max(1).unsigned_abs());
        let mut g = self.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(ref res) = *g {
                return res.clone();
            }
            if signal.aborted() {
                return Err(BotMcpInspectError::Aborted(signal.reason()));
            }
            let elapsed = clock.monotonic();
            if elapsed >= deadline {
                return Err(BotMcpInspectError::Timeout);
            }
            let wait_for = (deadline - elapsed).min(Duration::from_millis(5));
            let (ng, _) = self.cvar.wait_timeout(g, wait_for).unwrap_or_else(|e| e.into_inner());
            g = ng;
        }
    }
}

struct CacheState {
    entries: HashMap<String, ScopeCacheEntry>,
    failures: HashMap<String, FailureRecord>,
    inflight: HashMap<String, Arc<InFlight>>,
    /// Servers whose last answer was a list Aiden can't use.
    unusable: HashSet<String>,
}

/// Shared MCP scope cache (`createBotMcpScopeCache`).
#[derive(Clone)]
pub struct BotMcpScopeCache {
    inner: Arc<CacheInner>,
}

struct CacheInner {
    opts: BotMcpScopeCacheOptions,
    state: Mutex<CacheState>,
}

impl CacheInner {
    fn last_good_locked(&self, st: &CacheState, server_id: &str, fp: &str) -> Option<Vec<BotMcpScopeTool>> {
        let entry = st.entries.get(server_id)?;
        if entry.connection_fingerprint != fp {
            return None;
        }
        if (self.opts.now)() - entry.verified_at < self.opts.grace_ms { Some(entry.tools.clone()) } else { None }
    }

    /// The result a just-finished flight left behind: fresh tools, or a failure still backing off.
    fn settled_since_locked(
        &self,
        st: &CacheState,
        server_id: &str,
        fp: &str,
        cur_gen: u64,
    ) -> Option<Result<Vec<BotMcpScopeTool>, BotMcpInspectError>> {
        let now = (self.opts.now)();
        if let Some(entry) = st.entries.get(server_id)
            && entry.connection_fingerprint == fp
            && entry.generation == cur_gen
            && now - entry.verified_at < self.opts.ttl_ms
        {
            return Some(Ok(entry.tools.clone()));
        }
        st.failures
            .get(server_id)
            .filter(|f| f.connection_fingerprint == fp && f.generation == cur_gen && now < f.retry_at)
            .map(|f| Err(BotMcpInspectError::Backoff(f.kind)))
    }

    fn record_failure_locked(
        &self,
        st: &mut CacheState,
        server_id: &str,
        fp: &str,
        cur_gen: u64,
        err: &BotMcpInspectError,
    ) -> FailureRecord {
        let attempts = st
            .failures
            .get(server_id)
            .filter(|p| p.connection_fingerprint == fp)
            .map_or(1, |p| p.attempts.saturating_add(1));
        let shift = (attempts.saturating_sub(1)).min(30);
        let delay = self.opts.failure_backoff_ms.saturating_mul(1i64 << shift).min(self.opts.failure_backoff_max_ms);
        let kind = inspection_failure_kind(err);
        let rec = FailureRecord {
            connection_fingerprint: fp.to_owned(),
            generation: cur_gen,
            kind,
            attempts,
            retry_at: (self.opts.now)() + delay,
        };
        st.failures.insert(server_id.to_owned(), rec.clone());
        rec
    }

    fn start_or_join_flight(
        self: &Arc<Self>,
        server: &BotMcpServer,
        fp: &str,
        cur_gen: u64,
        connector_scope: Option<String>,
        inspect: Arc<dyn Fn(&BotMcpServer, &BotAbortSignal) -> Result<Vec<BotMcpRemoteTool>, String> + Send + Sync>,
        background_report: bool,
    ) -> (Arc<InFlight>, bool) {
        let key = json!([server.id, fp, cur_gen, connector_scope]).to_string();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = st.inflight.get(&key) {
            return (existing.clone(), false);
        }
        // The caller read the cache under an earlier lock. A flight that landed since then already
        // answered this question; starting another would inspect the connection twice.
        if let Some(settled) = self.settled_since_locked(&st, &server.id, fp, cur_gen) {
            let flight = InFlight::new();
            flight.complete(settled);
            return (flight, false);
        }
        let flight = InFlight::new();
        st.inflight.insert(key.clone(), flight.clone());
        drop(st);

        let me = self.clone();
        let srv = server.clone();
        let fp_s = fp.to_owned();
        let fl = flight.clone();
        let deadline_ms = self.opts.inspection_deadline_ms;

        std::thread::spawn(move || {
            let worker_sig = BotAbortSignal::new();
            let result_slot = Arc::new((Mutex::new(None::<Result<Vec<BotMcpRemoteTool>, String>>), Condvar::new()));
            let rs_c = result_slot.clone();
            let srv_w = srv.clone();
            let sig_w = worker_sig.clone();
            let scope_w = connector_scope.clone();
            std::thread::spawn(move || {
                let res = match scope_w.as_deref() {
                    Some(sc) => with_bot_connector_inventory_scope(sc, || inspect(&srv_w, &sig_w)),
                    None => inspect(&srv_w, &sig_w),
                };
                *rs_c.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                rs_c.1.notify_all();
            });

            let clock = SystemClock::new();
            let deadline = Duration::from_millis(deadline_ms.max(1).unsigned_abs());
            // An inventory the server answered but Aiden cannot use is not a failed connection: it
            // is reported, but it starts no backoff.
            let mut unusable = false;
            let outcome: Result<Vec<BotMcpScopeTool>, BotMcpInspectError> = {
                let mut g = result_slot.0.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(res) = g.take() {
                        break match res {
                            Ok(remote) => {
                                project_scope_tools(&project_bot_composio_inventory(&srv, &remote)).map_err(|error| {
                                    unusable = true;
                                    BotMcpInspectError::Failed(error)
                                })
                            }
                            Err(e) => Err(BotMcpInspectError::Failed(e)),
                        };
                    }
                    let elapsed = clock.monotonic();
                    if elapsed >= deadline {
                        worker_sig.abort("Bot MCP server inspection deadline elapsed.");
                        break Err(BotMcpInspectError::Timeout);
                    }
                    let wait_for = (deadline - elapsed).min(Duration::from_millis(5));
                    let (ng, _) = result_slot.1.wait_timeout(g, wait_for).unwrap_or_else(|e| e.into_inner());
                    g = ng;
                }
            };

            let mut report_payload = None;
            {
                let mut st = me.state.lock().unwrap_or_else(|e| e.into_inner());
                // One that `forget_failure` let go says nothing about the connection that is open now.
                let current = st.inflight.get(&key).is_some_and(|flight| Arc::ptr_eq(flight, &fl));
                if current {
                    st.inflight.remove(&key);
                }
                if unusable {
                    st.unusable.insert(srv.id.clone());
                } else {
                    st.unusable.remove(&srv.id);
                }
                match &outcome {
                    Ok(tools) => {
                        if (me.opts.generation)() == cur_gen {
                            st.entries.insert(
                                srv.id.clone(),
                                ScopeCacheEntry {
                                    connection_fingerprint: fp_s.clone(),
                                    generation: cur_gen,
                                    verified_at: (me.opts.now)(),
                                    tools: tools.clone(),
                                },
                            );
                            if st.failures.get(&srv.id).is_some_and(|f| f.connection_fingerprint == fp_s) {
                                st.failures.remove(&srv.id);
                            }
                        }
                    }
                    Err(err) => {
                        if current && !unusable && (me.opts.generation)() == cur_gen {
                            me.record_failure_locked(&mut st, &srv.id, &fp_s, cur_gen, err);
                        }
                        if background_report {
                            let kept = me.last_good_locked(&st, &srv.id, &fp_s).is_some_and(|t| !t.is_empty());
                            report_payload = Some(BotMcpInspectionFailureReport {
                                server: srv.clone(),
                                kind: inspection_failure_kind(err),
                                error: err.to_string(),
                                kept_last_good: kept,
                            });
                        }
                    }
                }
            }
            fl.complete(outcome);
            if let (Some(rep), Some(cb)) = (report_payload, me.opts.report_failure.as_ref()) {
                cb(rep);
            }
        });

        (flight, true)
    }
}

impl BotMcpScopeCache {
    /// Create a new MCP scope cache.
    pub fn new(opts: BotMcpScopeCacheOptions) -> Self {
        Self {
            inner: Arc::new(CacheInner {
                opts,
                state: Mutex::new(CacheState {
                    entries: HashMap::new(),
                    failures: HashMap::new(),
                    inflight: HashMap::new(),
                    unusable: HashSet::new(),
                }),
            }),
        }
    }

    /// Inspect or reuse cached tools for `(server, connection_fingerprint)`.
    pub fn inspect(
        &self,
        server: &BotMcpServer,
        connection_fingerprint: &str,
        signal: &BotAbortSignal,
        inspect_fn: Arc<dyn Fn(&BotMcpServer, &BotAbortSignal) -> Result<Vec<BotMcpRemoteTool>, String> + Send + Sync>,
    ) -> Result<Vec<BotMcpScopeTool>, BotMcpInspectError> {
        if signal.aborted() {
            return Err(BotMcpInspectError::Aborted(signal.reason()));
        }
        let cur_gen = (self.inner.opts.generation)();
        let selected = bot_connector_inventory_server();

        let (hit_fresh, hit_stale, failed_rec, retry_due) = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.entries.get(&server.id).cloned();
            let failure =
                st.failures.get(&server.id).filter(|f| f.connection_fingerprint == connection_fingerprint).cloned();
            let retry_due =
                failure.as_ref().is_none_or(|f| f.generation != cur_gen || (self.inner.opts.now)() >= f.retry_at);
            let mut fresh = None;
            let mut stale = None;
            if let Some(e) = entry
                && e.connection_fingerprint == connection_fingerprint
                && e.generation == cur_gen
            {
                let age = (self.inner.opts.now)() - e.verified_at;
                if age < self.inner.opts.ttl_ms {
                    fresh = Some(e.tools);
                } else if age < self.inner.opts.grace_ms {
                    stale = Some(e.tools);
                }
            }
            (fresh, stale, failure, retry_due)
        };

        if let Some(tools) = hit_fresh {
            return Ok(tools);
        }
        if let Some(tools) = hit_stale {
            if selected.as_deref().is_some_and(|s| s != server.id) {
                return Err(BotMcpInspectError::Failed(
                    "Unattended watch admission cannot discover another connector.".into(),
                ));
            }
            if retry_due {
                let _ = self.inner.start_or_join_flight(
                    server,
                    connection_fingerprint,
                    cur_gen,
                    selected,
                    inspect_fn,
                    true,
                );
            }
            return Ok(tools);
        }
        if selected.as_deref().is_some_and(|s| s != server.id) {
            return Err(BotMcpInspectError::Failed(
                "Unattended watch admission cannot discover another connector.".into(),
            ));
        }
        if let Some(fail) = failed_rec {
            if retry_due {
                let _ = self.inner.start_or_join_flight(
                    server,
                    connection_fingerprint,
                    cur_gen,
                    selected,
                    inspect_fn,
                    true,
                );
            }
            return Err(BotMcpInspectError::Backoff(fail.kind));
        }
        let (flight, _) =
            self.inner.start_or_join_flight(server, connection_fingerprint, cur_gen, selected, inspect_fn, false);
        flight.wait_with_deadline(self.inner.opts.inspection_deadline_ms.saturating_add(50), signal)
    }

    /// Return last good tools within the grace window.
    pub fn last_good(&self, server_id: &str, connection_fingerprint: &str) -> Option<Vec<BotMcpScopeTool>> {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        self.inner.last_good_locked(&st, server_id, connection_fingerprint)
    }

    /// Whether [`Self::inspect`] would hold its caller while `server_id` is asked: nothing is known of
    /// it, neither its tools nor that it failed.
    pub fn is_unknown(&self, server_id: &str) -> bool {
        let generation = (self.inner.opts.generation)();
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let known = st.entries.get(server_id).is_some_and(|entry| {
            entry.generation == generation && (self.inner.opts.now)() - entry.verified_at < self.inner.opts.grace_ms
        });
        !known && !st.failures.contains_key(server_id)
    }

    /// Whether `server_id` failed long enough ago to be asked again.
    pub fn is_due(&self, server_id: &str) -> bool {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.failures.get(server_id).is_some_and(|failure| (self.inner.opts.now)() >= failure.retry_at)
    }

    /// Whether `server_id` answered, with a list of tools that Aiden can't use.
    pub fn lists_unusable_tools(&self, server_id: &str) -> bool {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).unusable.contains(server_id)
    }

    /// Forgets that `server_id` failed or had no tools, also in a look that has not ended yet, so the
    /// next one asks it again.
    pub fn forget_failure(&self, server_id: &str) {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.failures.remove(server_id);
        let id = Value::from(server_id);
        st.inflight
            .retain(|key, _| serde_json::from_str::<Vec<Value>>(key).is_ok_and(|parts| parts.first() != Some(&id)));
        if st.entries.get(server_id).is_some_and(|entry| entry.tools.is_empty()) {
            st.entries.remove(server_id);
        }
    }

    /// Clear all cached scopes and failure records.
    pub fn clear(&self) {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.entries.clear();
        st.failures.clear();
        st.unusable.clear();
    }
}

/// Dependencies for `resolve_bot_mcp_inventory`.
#[derive(Clone)]
pub struct BotMcpInventoryDeps {
    /// List configured MCP servers.
    pub list_servers: Arc<dyn Fn() -> Result<Vec<BotMcpServer>, String> + Send + Sync>,
    /// Compute credential signature for a server.
    pub credential_signature: Arc<dyn Fn(&BotMcpServer, &BotAbortSignal) -> Result<String, String> + Send + Sync>,
    /// Inspect remote tools for a server.
    pub inspect_tools:
        Arc<dyn Fn(&BotMcpServer, &BotAbortSignal) -> Result<Vec<BotMcpRemoteTool>, String> + Send + Sync>,
    /// Reconcile durable incarnations.
    pub reconcile_incarnations:
        Arc<dyn Fn(&[(String, String)]) -> Result<Vec<BotMcpIncarnationRow>, String> + Send + Sync>,
    /// Optional discovery deadline (ms, default 10s).
    pub deadline_ms: Option<i64>,
    /// Optional shared scope cache.
    pub scope_cache: Option<BotMcpScopeCache>,
    /// Optional failure reporter.
    pub report_failure: Option<Arc<dyn Fn(BotMcpInspectionFailureReport) + Send + Sync>>,
}

/// What discovery has learnt so far; the caller reads it when the work or the deadline ends.
#[derive(Default)]
struct DiscoveryProgress {
    enabled: Option<Vec<(BotMcpServer, String)>>,
    verified: HashMap<String, Vec<BotMcpScopeTool>>,
    failed: HashSet<String>,
    done: Option<Result<(), String>>,
}

struct Discovery {
    progress: Mutex<DiscoveryProgress>,
    changed: Condvar,
}

impl Discovery {
    fn lock(&self) -> std::sync::MutexGuard<'_, DiscoveryProgress> {
        self.progress.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn run_discovery(
    discovery: &Arc<Discovery>,
    cache: &BotMcpScopeCache,
    signal: &BotAbortSignal,
    deps: &BotMcpInventoryDeps,
) -> Result<(), String> {
    let servers = bot_servers((deps.list_servers)()?);
    let identities = resolve_bot_mcp_connection_identities(
        signal,
        &|| Ok(servers.clone()),
        deps.credential_signature.as_ref(),
        deps.reconcile_incarnations.as_ref(),
    )?;
    let mut fingerprints: HashMap<String, String> =
        identities.into_iter().map(|identity| (identity.server_id, identity.connection_fingerprint)).collect();
    // A server switched off for the model has no Bot scope at all.
    let mut enabled = Vec::new();
    for server in servers.into_iter().filter(|s| s.enabled && mcp_server_offers_tools(Some(s.exposure))) {
        let fingerprint = fingerprints.remove(&server.id).ok_or("Bot MCP connection identity was not resolved.")?;
        enabled.push((server, fingerprint));
    }
    discovery.lock().enabled = Some(enabled.clone());
    let selected = bot_connector_inventory_server();
    std::thread::scope(|scope| {
        for (server, fingerprint) in &enabled {
            let selected = selected.as_deref();
            scope.spawn(move || {
                let inspect = || Ok(cache.inspect(server, fingerprint, signal, deps.inspect_tools.clone()));
                let result = match selected {
                    Some(selected) => with_bot_connector_inventory_scope(selected, inspect),
                    None => inspect(),
                }
                .unwrap_or_else(|error: String| Err(BotMcpInspectError::Failed(error)));
                // A deadline abort is reported once by the caller, with the other stragglers.
                if signal.aborted() {
                    return;
                }
                let error = match result {
                    Ok(tools) => {
                        discovery.lock().verified.insert(server.id.clone(), tools);
                        return;
                    }
                    Err(error) => error,
                };
                discovery.lock().failed.insert(server.id.clone());
                // Already reported when the attempt that started the backoff failed.
                if matches!(error, BotMcpInspectError::Backoff(_)) {
                    return;
                }
                if let Some(report) = &deps.report_failure {
                    report(BotMcpInspectionFailureReport {
                        server: server.clone(),
                        kind: inspection_failure_kind(&error),
                        error: error.to_string(),
                        kept_last_good: cache.last_good(&server.id, fingerprint).is_some_and(|t| !t.is_empty()),
                    });
                }
            });
        }
    });
    Ok(())
}

/// Resolve Bot MCP inventory (`resolveBotMcpInventory`).
///
/// Every step, the connection identities included, ends at the parent's cancellation or the
/// discovery deadline, whichever is first.
pub fn resolve_bot_mcp_inventory(
    parent_signal: &BotAbortSignal,
    deps: &BotMcpInventoryDeps,
) -> Result<Vec<BotMcpScope>, String> {
    if parent_signal.aborted() {
        return Err(parent_signal.reason());
    }
    let deadline_ms = deps.deadline_ms.unwrap_or(BOT_MCP_DISCOVERY_DEADLINE_MS);
    if !(1..=30_000).contains(&deadline_ms) {
        return Err("Bot MCP discovery deadline is invalid.".to_owned());
    }
    let cache = deps.scope_cache.clone().unwrap_or_else(|| {
        BotMcpScopeCache::new(BotMcpScopeCacheOptions {
            ttl_ms: 0,
            grace_ms: 0,
            inspection_deadline_ms: deadline_ms,
            ..Default::default()
        })
    });
    let clock = SystemClock::new();
    let deadline = Duration::from_millis(deadline_ms.unsigned_abs());
    let own_signal = BotAbortSignal::new();
    let signal = BotAbortSignal::any(&[parent_signal.clone(), own_signal.clone()]);
    let discovery = Arc::new(Discovery { progress: Mutex::new(DiscoveryProgress::default()), changed: Condvar::new() });
    {
        let discovery = discovery.clone();
        let cache = cache.clone();
        let signal = signal.clone();
        let deps = deps.clone();
        let selected = bot_connector_inventory_server();
        std::thread::spawn(move || {
            let work = || run_discovery(&discovery, &cache, &signal, &deps);
            // A panicking port ends discovery as an error, never as a hang until the deadline.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match selected.as_deref() {
                Some(selected) => with_bot_connector_inventory_scope(selected, work),
                None => work(),
            }))
            .unwrap_or_else(|_| Err("Bot MCP inventory discovery failed.".to_owned()));
            discovery.lock().done = Some(result);
            discovery.changed.notify_all();
        });
    }
    let (enabled, verified, failed) = {
        let mut progress = discovery.lock();
        loop {
            if let Some(result) = progress.done.take() {
                if parent_signal.aborted() {
                    return Err(parent_signal.reason());
                }
                result?;
                break;
            }
            if parent_signal.aborted() {
                return Err(parent_signal.reason());
            }
            let elapsed = clock.monotonic();
            if elapsed >= deadline {
                own_signal.abort("Bot MCP inventory discovery deadline elapsed.");
                break;
            }
            let wait = (deadline - elapsed).min(Duration::from_millis(5));
            progress =
                discovery.changed.wait_timeout(progress, wait).unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
        // Discovery ended before connection identities existed: nothing can be bound.
        let Some(enabled) = progress.enabled.take() else { return Ok(Vec::new()) };
        (enabled, std::mem::take(&mut progress.verified), std::mem::take(&mut progress.failed))
    };
    let mut scopes = Vec::new();
    for (server, fingerprint) in enabled {
        let tools = verified.get(&server.id).cloned().or_else(|| {
            let kept = cache.last_good(&server.id, &fingerprint);
            if !failed.contains(&server.id)
                && let Some(report) = &deps.report_failure
            {
                report(BotMcpInspectionFailureReport {
                    server: server.clone(),
                    kind: BotMcpInspectionFailure::TimedOut,
                    error: signal.reason(),
                    kept_last_good: kept.as_ref().is_some_and(|tools| !tools.is_empty()),
                });
            }
            kept
        });
        let Some(mut tools) = tools else { continue };
        // Hidden tools never reach a Bot's catalog, grants or children.
        tools.retain(|tool| !is_mcp_tool_hidden(Some(server.exposure), &server.hidden_tools, tool.tool_name()));
        if !tools.is_empty() {
            scopes.push(BotMcpScope { server_id: server.id, connection_fingerprint: fingerprint, tools });
        }
    }
    scopes.sort_by(|left, right| locale_compare(&left.server_id, &right.server_id));
    own_signal.abort("Bot MCP inventory discovery completed.");
    Ok(scopes)
}
