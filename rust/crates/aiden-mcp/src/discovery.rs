//! `main/services/mcp-tool-discovery-core.ts`: request deadlines, parallel per-server
//! collection, strict and deferred admission, the recent-failure cache, built-tool memo,
//! prewarm bookkeeping and connection activity.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use tokio::sync::watch;

use crate::identity::{McpAgentTool, assert_unique_mcp_agent_tool_names};
use crate::rpc::{AbortSignal, CallOptions, McpError, McpErrorKind, McpFuture};

pub use crate::diagnostics::as_mcp_deadline_error;

/// `McpDiscoveryDeadlines`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpDiscoveryDeadlines {
    /// Transport start plus `initialize`.
    pub connect_ms: u64,
    /// One `tools/list` round trip.
    pub list_ms: u64,
}

/// `MCP_DISCOVERY_DEADLINES`.
pub const MCP_DISCOVERY_DEADLINES: McpDiscoveryDeadlines = McpDiscoveryDeadlines { connect_ms: 10_000, list_ms: 5_000 };

/// `mcpServerDiscoveryBudgetMs`.
pub fn mcp_server_discovery_budget_ms(deadlines: McpDiscoveryDeadlines) -> u64 {
    deadlines.connect_ms + deadlines.list_ms + 2_000
}

/// `mcpRequestDeadline`.
pub fn mcp_request_deadline(ms: u64, signal: Option<AbortSignal>) -> CallOptions {
    CallOptions { timeout_ms: Some(ms), signal, ..CallOptions::default() }
}

/// `MCP_TOOL_CALL_TIMEOUT_MS`.
pub const MCP_TOOL_CALL_TIMEOUT_MS: u64 = 60_000;

/// A non-strict merge's report of an unavailable or colliding server.
pub type UnavailableHandler<'a> = dyn Fn(&DiscoveryServer, McpError) + Send + Sync + 'a;

/// Servers admitted only once they finish (within their own budget), never late.
pub type AwaitServerHandler = dyn Fn(&DiscoveryServer) -> bool + Send + Sync;

/// The result of one server's discovery (`PromiseSettledResult`).
#[derive(Debug, Clone)]
pub enum Settled<T> {
    /// The server answered.
    Fulfilled(T),
    /// It failed or missed its deadline.
    Rejected(McpError),
}

impl<T> Settled<T> {
    /// The value when fulfilled.
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Fulfilled(value) => Some(value),
            Self::Rejected(_) => None,
        }
    }

    /// The error when rejected.
    pub fn error(&self) -> Option<&McpError> {
        match self {
            Self::Fulfilled(_) => None,
            Self::Rejected(error) => Some(error),
        }
    }

    /// The error, moving it out.
    pub fn into_error(self) -> Option<McpError> {
        match self {
            Self::Fulfilled(_) => None,
            Self::Rejected(error) => Some(error),
        }
    }
}

/// A server involved in discovery. Only its display name is policy-relevant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryServer {
    /// Configured id/name.
    pub name: String,
}

impl DiscoveryServer {
    /// A named server.
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

impl From<&str> for DiscoveryServer {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

/// One server's discovered tools (`{ tools }`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpServerDiscoveryResult {
    /// The tools.
    pub tools: Vec<McpAgentTool>,
}

/// A server's tools under construction, for tests: `agentTool(name)`.
pub fn agent_tool(name: impl Into<String>) -> McpAgentTool {
    McpAgentTool { name: name.into(), ..McpAgentTool::default() }
}

/// `raceDeadline(operation, ms, label, signal)`: settle with the operation, or reject at the
/// deadline or on abort. The operation keeps running; its late rejection is observed.
pub async fn race_deadline<T>(
    operation: impl Future<Output = T>,
    ms: u64,
    label: &str,
    signal: Option<AbortSignal>,
) -> Result<T, McpError>
where
    T: Send,
{
    let work = operation;
    match signal {
        Some(signal) => {
            if let Some(reason) = signal.reason() {
                return Err(reason);
            }
            tokio::select! {
                value = work => Ok(value),
                reason = signal.cancelled() => Err(reason),
                _ = tokio::time::sleep(Duration::from_millis(ms)) => Err(McpError::deadline(label, ms)),
            }
        }
        None => match tokio::time::timeout(Duration::from_millis(ms), work).await {
            Ok(value) => Ok(value),
            Err(_) => Err(McpError::deadline(label, ms)),
        },
    }
}

/// `settleMcpServerDiscovery`: run each server's discovery concurrently under its own budget,
/// returning results in input order.
pub async fn settle_mcp_server_discovery<R>(
    servers: &[DiscoveryServer],
    discover: impl Fn(DiscoveryServer) -> McpFuture<'static, Result<R, McpError>> + Send + Sync + 'static,
    budget_ms: u64,
    signal: Option<AbortSignal>,
) -> Vec<Settled<R>>
where
    R: Send + 'static,
{
    let discover = Arc::new(discover);
    let mut tasks = Vec::new();
    for server in servers {
        let discover = discover.clone();
        let server = server.clone();
        let signal = signal.clone();
        tasks.push(tokio::spawn(async move {
            let label = format!("MCP server \"{}\"", server.name);
            let result = {
                let server = server.clone();
                race_deadline(async move { discover(server).await }, budget_ms, &label, signal).await
            };
            let result = match result {
                Ok(inner) => inner,
                Err(error) => Err(error),
            };
            match result {
                Ok(value) => Settled::Fulfilled(value),
                Err(error) => Settled::Rejected(error),
            }
        }));
    }
    let mut settled = Vec::new();
    for task in tasks {
        match task.await {
            Ok(result) => settled.push(result),
            Err(_) => settled.push(Settled::Rejected(McpError::io("MCP discovery task failed."))),
        }
    }
    settled
}

fn mcp_unavailable_error(server: &DiscoveryServer, error: &McpError) -> McpError {
    McpError::io(format!("MCP server \"{}\" is unavailable: {}", server.name, error.message()))
}

/// `mergeMcpServerDiscovery` with `onUnavailable`.
pub fn merge_mcp_server_discovery(
    servers: &[DiscoveryServer],
    settled: &[Settled<McpServerDiscoveryResult>],
    strict: bool,
    on_unavailable: Option<&UnavailableHandler<'_>>,
) -> Result<Vec<McpAgentTool>, McpError> {
    let mut all: Vec<McpAgentTool> = Vec::new();
    for (index, result) in settled.iter().enumerate() {
        let server = &servers[index];
        let outcome = match result {
            Settled::Rejected(error) => Err(error.clone()),
            Settled::Fulfilled(value) => {
                let mut combined = all.clone();
                combined.extend(value.tools.iter().cloned());
                assert_unique_mcp_agent_tool_names(combined.iter()).map_err(McpError::io).map(|()| &value.tools)
            }
        };
        match outcome {
            Ok(tools) => all.extend(tools.iter().cloned()),
            Err(error) => {
                if strict {
                    return Err(mcp_unavailable_error(server, &error));
                }
                if let Some(callback) = on_unavailable {
                    callback(server, as_mcp_deadline_error(error));
                }
            }
        }
    }
    if strict && !servers.is_empty() && all.is_empty() {
        return Err(McpError::io("The approved MCP servers did not provide any tools."));
    }
    Ok(all)
}

/// `MCP_DEFERRED_ADMISSION_WINDOW_MS`.
pub const MCP_DEFERRED_ADMISSION_WINDOW_MS: u64 = 1_500;

struct LateInner {
    tools: Arc<Mutex<Vec<McpAgentTool>>>,
    finished: watch::Receiver<usize>,
    total: usize,
}

/// `McpLateDiscovery`: tools from servers that finished after their turn started.
#[derive(Clone, Default)]
pub struct McpLateDiscovery {
    inner: Option<Arc<LateInner>>,
}

impl std::fmt::Debug for McpLateDiscovery {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpLateDiscovery")
            .field("pending", &self.pending())
            .field("tools", &self.tools().len())
            .finish()
    }
}

/// `NO_LATE_MCP_DISCOVERY`.
pub const NO_LATE_MCP_DISCOVERY: McpLateDiscovery = McpLateDiscovery { inner: None };

impl McpLateDiscovery {
    /// Accepted late tools, in completion order.
    pub fn tools(&self) -> Vec<McpAgentTool> {
        match &self.inner {
            Some(inner) => inner.tools.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            None => Vec::new(),
        }
    }

    /// Servers still discovering.
    pub fn pending(&self) -> usize {
        match &self.inner {
            Some(inner) => inner.total - *inner.finished.borrow(),
            None => 0,
        }
    }

    /// Resolve once no server is still discovering; `signal` stops only this wait.
    pub async fn settled(&self, signal: Option<&AbortSignal>) -> Result<(), McpError> {
        match &self.inner {
            None => match signal {
                Some(signal) => signal.check(),
                None => Ok(()),
            },
            Some(inner) => {
                if let Some(signal) = signal {
                    signal.check()?;
                }
                let mut receiver = inner.finished.clone();
                while *receiver.borrow() < inner.total {
                    match signal {
                        Some(signal) => {
                            tokio::select! {
                                changed = receiver.changed() => { if changed.is_err() { break; } }
                                reason = signal.cancelled() => return Err(reason),
                            }
                        }
                        None => {
                            if receiver.changed().await.is_err() {
                                break;
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

/// `admitMcpServerDiscovery` result: base tools and the deferred inventory.
#[derive(Debug, Clone)]
pub struct McpAdmission {
    /// Tools ready inside the window and awaited servers.
    pub tools: Vec<McpAgentTool>,
    /// Late discovery.
    pub late: McpLateDiscovery,
}

#[derive(Default)]
struct LateState {
    accepted: Vec<McpAgentTool>,
    late: Arc<Mutex<Vec<McpAgentTool>>>,
}

/// `admitMcpServerDiscovery`: deferred admission for codemode/tool_search turns.
pub async fn admit_mcp_server_discovery(
    servers: &[DiscoveryServer],
    discover: impl Fn(DiscoveryServer) -> McpFuture<'static, Result<McpServerDiscoveryResult, McpError>>
    + Send
    + Sync
    + 'static,
    budget_ms: u64,
    window_ms: u64,
    signal: Option<AbortSignal>,
    on_unavailable: Option<Arc<UnavailableHandler<'static>>>,
    await_server: Option<Arc<AwaitServerHandler>>,
) -> McpAdmission {
    let total = servers.len();
    let results: Arc<Mutex<Vec<Option<Settled<McpServerDiscoveryResult>>>>> = Arc::new(Mutex::new(vec![None; total]));
    let state = Arc::new(Mutex::new(LateState::default()));
    let gate = Arc::new(Mutex::new(false));
    let (finished_sender, finished_receiver) = watch::channel(0usize);
    let finished_sender = Arc::new(finished_sender);
    let awaited_total =
        servers.iter().filter(|server| await_server.as_ref().is_some_and(|predicate| predicate(server))).count();
    let (awaited_sender, awaited_receiver) = watch::channel(awaited_total);
    let (awaited_sender, awaited_receiver) = (Arc::new(awaited_sender), awaited_receiver);
    let discover = Arc::new(discover);

    for (index, server) in servers.iter().cloned().enumerate() {
        let awaited = await_server.as_ref().is_some_and(|predicate| predicate(&server));
        let results = results.clone();
        let state = state.clone();
        let gate = gate.clone();
        let finished_sender = finished_sender.clone();
        let awaited_sender = awaited_sender.clone();
        let on_unavailable = on_unavailable.clone();
        let discover = discover.clone();
        let server_for_task = server.clone();
        let budget_label = format!("MCP server \"{}\"", server.name);
        let signal_for_task = signal.clone();
        tokio::spawn(async move {
            let result = race_deadline(
                async move { (discover)(server_for_task).await },
                budget_ms,
                &budget_label,
                signal_for_task,
            )
            .await;
            let result = match result {
                Ok(inner) => inner,
                Err(error) => Err(error),
            };
            let settled = match result {
                Ok(value) => Settled::Fulfilled(value),
                Err(error) => Settled::Rejected(error),
            };
            let admitted = gate.lock().unwrap_or_else(PoisonError::into_inner);
            results.lock().unwrap_or_else(PoisonError::into_inner)[index] = Some(settled.clone());
            if *admitted {
                accept_late(&server, settled, &state, on_unavailable.as_deref());
            }
            // Counted last: whoever waits in `settled` then sees this server's tools or its report.
            finished_sender.send_modify(|finished| *finished += 1);
            drop(admitted);
            if awaited {
                awaited_sender.send_modify(|remaining| *remaining = remaining.saturating_sub(1));
            }
        });
    }

    let all = {
        let mut receiver = finished_receiver.clone();
        async move {
            while *receiver.borrow() < total {
                if receiver.changed().await.is_err() {
                    break;
                }
            }
        }
    };
    let window_and_awaited = {
        let mut receiver = awaited_receiver;
        async move {
            let awaited = async {
                while *receiver.borrow() > 0 {
                    if receiver.changed().await.is_err() {
                        break;
                    }
                }
            };
            tokio::join!(tokio::time::sleep(Duration::from_millis(window_ms)), awaited);
        }
    };
    tokio::select! {
        () = all => {}
        () = window_and_awaited => {}
    }

    let (snapshot, merged) = {
        let mut admitted = gate.lock().unwrap_or_else(PoisonError::into_inner);
        *admitted = true;
        let snapshot = results.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let ready: Vec<(usize, Settled<McpServerDiscoveryResult>)> = snapshot
            .iter()
            .cloned()
            .enumerate()
            .filter_map(|(index, result)| result.map(|result| (index, result)))
            .collect();
        let ready_servers: Vec<DiscoveryServer> = ready.iter().map(|(index, _)| servers[*index].clone()).collect();
        let ready_results: Vec<Settled<McpServerDiscoveryResult>> =
            ready.into_iter().map(|(_, result)| result).collect();
        let merged = merge_mcp_server_discovery(
            &ready_servers,
            &ready_results,
            false,
            on_unavailable.as_ref().map(|callback| callback.as_ref() as &UnavailableHandler<'_>),
        )
        .unwrap_or_default();
        (snapshot, merged)
    };
    state.lock().unwrap_or_else(PoisonError::into_inner).accepted.extend(merged.clone());
    let ready_count = snapshot.iter().filter(|result| result.is_some()).count();
    let late = if ready_count == total {
        NO_LATE_MCP_DISCOVERY
    } else {
        let late_tools = state.lock().unwrap_or_else(PoisonError::into_inner).late.clone();
        McpLateDiscovery { inner: Some(Arc::new(LateInner { tools: late_tools, finished: finished_receiver, total })) }
    };
    McpAdmission { tools: merged, late }
}

fn accept_late(
    server: &DiscoveryServer,
    result: Settled<McpServerDiscoveryResult>,
    state: &Mutex<LateState>,
    on_unavailable: Option<&UnavailableHandler<'_>>,
) {
    let state = state.lock().unwrap_or_else(PoisonError::into_inner);
    match result {
        Settled::Rejected(error) => {
            if let Some(callback) = on_unavailable {
                callback(server, as_mcp_deadline_error(error));
            }
        }
        Settled::Fulfilled(value) => {
            let mut late = state.late.lock().unwrap_or_else(PoisonError::into_inner);
            let mut combined = state.accepted.clone();
            combined.extend(late.iter().cloned());
            combined.extend(value.tools.iter().cloned());
            match assert_unique_mcp_agent_tool_names(combined.iter()) {
                Ok(()) => late.extend(value.tools),
                Err(error) => {
                    drop(late);
                    if let Some(callback) = on_unavailable {
                        callback(server, McpError::io(error));
                    }
                }
            }
        }
    }
}

/// `MCP_RECENT_FAILURE_MS`.
pub const MCP_RECENT_FAILURE_MS: i64 = 45_000;

struct RecentFailure {
    generation: u64,
    until_ms: i64,
    error: McpError,
}

/// `McpRecentFailures`: a negative cache, remembered for one connection generation only.
pub struct McpRecentFailures {
    ttl_ms: i64,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    failures: Mutex<HashMap<String, RecentFailure>>,
}

impl McpRecentFailures {
    /// A cache with `ttl_ms`.
    pub fn new(ttl_ms: i64, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self { ttl_ms, now, failures: Mutex::new(HashMap::new()) }
    }

    /// `record(id, generation, error)`.
    pub fn record(&self, id: &str, generation: u64, error: McpError) {
        let until_ms = (self.now)() + self.ttl_ms;
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), RecentFailure { generation, until_ms, error });
    }

    /// The failure to report instead of retrying, while it is still fresh.
    pub fn recent(&self, id: &str, generation: u64) -> Option<(McpError, i64)> {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        let failure = failures.get(id)?;
        let retry_in_ms = failure.until_ms - (self.now)();
        if failure.generation != generation || retry_in_ms <= 0 {
            failures.remove(id);
            return None;
        }
        Some((failure.error.clone(), retry_in_ms))
    }

    /// Drop one entry.
    pub fn clear(&self, id: &str) {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
    }

    /// Drop every entry.
    pub fn clear_all(&self) {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// One memo dependency. `Object.is` for objects is identity; primitives compare equal.
#[derive(Clone)]
pub enum Dependency {
    /// An object dependency, compared by identity.
    Identity(Arc<dyn std::any::Any + Send + Sync>),
    /// A primitive dependency, compared by value.
    Equal(Value),
}

impl Dependency {
    /// Wrap an object dependency.
    pub fn identity(value: Arc<dyn std::any::Any + Send + Sync>) -> Self {
        Self::Identity(value)
    }

    /// Wrap a JSON primitive/array dependency.
    pub fn equal(value: Value) -> Self {
        Self::Equal(value)
    }
}

impl PartialEq for Dependency {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Identity(left), Self::Identity(right)) => Arc::ptr_eq(left, right),
            (Self::Equal(left), Self::Equal(right)) => left == right,
            _ => false,
        }
    }
}

impl std::fmt::Debug for Dependency {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Identity(_) => formatter.write_str("Dependency::Identity"),
            Self::Equal(value) => formatter.debug_tuple("Dependency::Equal").field(value).finish(),
        }
    }
}

struct MemoEntry<T> {
    dependencies: Vec<Dependency>,
    is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    value: T,
}

/// `McpBuiltToolsMemo`: reuse built tools while every dependency and the lease stay current.
pub struct McpBuiltToolsMemo<T> {
    entries: Mutex<HashMap<String, MemoEntry<T>>>,
}

impl<T> Default for McpBuiltToolsMemo<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> McpBuiltToolsMemo<T> {
    /// An empty memo.
    pub fn new() -> Self {
        Self { entries: Mutex::new(HashMap::new()) }
    }

    /// The value for `id` when every dependency is identical and the lease is current.
    ///
    /// The stored value must be cloneable to hand out a copy (`T: Clone`).
    pub fn get(&self, id: &str, dependencies: &[Dependency]) -> Option<T>
    where
        T: Clone,
    {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = entries.get(id)?;
        let same = entry.dependencies.len() == dependencies.len() && entry.dependencies == dependencies;
        if same && (entry.is_current)() {
            return Some(entry.value.clone());
        }
        entries.remove(id);
        None
    }

    /// The current value without checking dependencies; never connects or builds.
    pub fn peek(&self, id: &str) -> Option<T>
    where
        T: Clone,
    {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = entries.get(id)?;
        (entry.is_current)().then(|| entry.value.clone())
    }

    /// Store a value.
    pub fn set(
        &self,
        id: &str,
        dependencies: &[Dependency],
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
        value: T,
    ) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), MemoEntry { dependencies: dependencies.to_vec(), is_current, value });
    }

    /// Drop one entry.
    pub fn delete(&self, id: &str) {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
    }

    /// Drop every entry.
    pub fn clear(&self) {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// `McpPrewarmer`: one discovery per server at a time, none after shutdown, failures reported.
pub struct McpPrewarmer {
    is_shut_down: Arc<dyn Fn() -> bool + Send + Sync>,
    running: Arc<Mutex<HashMap<String, watch::Receiver<()>>>>,
}

impl McpPrewarmer {
    /// A prewarmer over `is_shut_down`.
    pub fn new(is_shut_down: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        Self { is_shut_down, running: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// Start `discover` unless one is already running; the future resolves when it settles.
    pub fn start(
        &self,
        id: &str,
        discover: McpFuture<'static, Result<(), McpError>>,
        on_failure: Arc<dyn Fn(McpError) + Send + Sync>,
    ) -> McpFuture<'static, ()> {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(receiver) = running.get(id) {
            return Box::pin(prewarm_settled(receiver.clone()));
        }
        if (self.is_shut_down)() {
            return Box::pin(async {});
        }
        let (sender, receiver) = watch::channel(());
        running.insert(id.to_owned(), receiver.clone());
        drop(running);
        let slot = PrewarmSlot { running: Arc::clone(&self.running), id: id.to_owned(), _settled: sender };
        tokio::spawn(async move {
            let _slot = slot;
            if let Err(error) = discover.await {
                on_failure(error);
            }
        });
        Box::pin(prewarm_settled(receiver))
    }
}

/// One running prewarm's place. It is given back however the prewarm ends, a panic included, so the
/// server can always be prewarmed again.
struct PrewarmSlot {
    running: Arc<Mutex<HashMap<String, watch::Receiver<()>>>>,
    id: String,
    /// Dropped last, which is what waiters see.
    _settled: watch::Sender<()>,
}

impl Drop for PrewarmSlot {
    fn drop(&mut self) {
        self.running.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
    }
}

async fn prewarm_settled(mut settled: watch::Receiver<()>) {
    while settled.changed().await.is_ok() {}
}

/// `connectMcpWithinDeadline` options.
#[derive(Debug, Clone, Default)]
pub struct ConnectDeadlineOptions {
    /// The bound; [`MCP_DISCOVERY_DEADLINES`]'s connect budget by default.
    pub ms: Option<u64>,
    /// The caller's cancellation.
    pub signal: Option<AbortSignal>,
    /// The label used in the deadline message.
    pub label: Option<String>,
}

/// `connectMcpWithinDeadline`: bound a whole connection attempt; on failure close the client,
/// and close again once the raw attempt settles.
pub async fn connect_mcp_within_deadline(
    connecting: McpFuture<'static, Result<(), McpError>>,
    close: Arc<dyn Fn() -> McpFuture<'static, Result<(), McpError>> + Send + Sync>,
    options: ConnectDeadlineOptions,
) -> Result<(), McpError> {
    let ms = options.ms.unwrap_or(MCP_DISCOVERY_DEADLINES.connect_ms);
    let label = options.label.unwrap_or_else(|| "The MCP connection".to_owned());
    match race_deadline(connecting, ms, &label, options.signal).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            close().await.ok();
            Err(error)
        }
        Err(error) => {
            let close_quietly = close.clone();
            close().await.ok();
            tokio::spawn(async move {
                close_quietly().await.ok();
            });
            Err(error)
        }
    }
}

/// `McpConnectionActivity`: idle bookkeeping for connection expiry.
pub struct McpConnectionActivity {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    last_active: Arc<Mutex<HashMap<String, i64>>>,
    in_flight: Arc<Mutex<HashMap<String, usize>>>,
}

impl McpConnectionActivity {
    /// Activity tracked against `now`.
    pub fn new(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self { now, last_active: Arc::new(Mutex::new(HashMap::new())), in_flight: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// Record activity now.
    pub fn touch(&self, id: &str) {
        self.last_active.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned(), (self.now)());
    }

    /// Mark a call as started; the returned function ends it exactly once, and dropping it unused (a
    /// cancelled call) ends it too, so the connection can still expire.
    pub fn begin(&self, id: &str) -> impl Fn() + Send + Sync + 'static {
        *self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).entry(id.to_owned()).or_default() += 1;
        self.touch(id);
        let ended = Arc::new(AtomicBool::new(false));
        let this = Arc::new(ActivityEnd {
            ended,
            in_flight: self.in_flight.clone(),
            now: self.now.clone(),
            id: id.to_owned(),
            last_active: self.last_active.clone(),
        });
        move || this.end()
    }

    /// Connections with no call in flight that were last touched at least `idle_ms` ago.
    pub fn idle(&self, ids: &[&str], idle_ms: i64) -> Vec<String> {
        let now = (self.now)();
        let in_flight = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        let last_active = self.last_active.lock().unwrap_or_else(PoisonError::into_inner);
        ids.iter()
            .filter(|id| {
                !in_flight.contains_key(**id) && now - last_active.get(**id).copied().unwrap_or(now) >= idle_ms
            })
            .map(|id| (*id).to_owned())
            .collect()
    }

    /// Forget a connection's last activity.
    pub fn forget(&self, id: &str) {
        self.last_active.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
    }
}

impl Drop for ActivityEnd {
    fn drop(&mut self) {
        self.end();
    }
}

struct ActivityEnd {
    ended: Arc<AtomicBool>,
    in_flight: Arc<Mutex<HashMap<String, usize>>>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    id: String,
    last_active: Arc<Mutex<HashMap<String, i64>>>,
}

impl ActivityEnd {
    fn end(&self) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut in_flight = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        let remaining = in_flight.get(&self.id).copied().unwrap_or(1).saturating_sub(1);
        if remaining > 0 {
            in_flight.insert(self.id.clone(), remaining);
        } else {
            in_flight.remove(&self.id);
        }
        drop(in_flight);
        self.last_active.lock().unwrap_or_else(PoisonError::into_inner).insert(self.id.clone(), (self.now)());
    }
}

/// The set of names in `tools`, for collision checks in callers that only have names.
pub fn tool_names(tools: &[McpAgentTool]) -> BTreeSet<String> {
    tools.iter().map(|tool| tool.name.clone()).collect()
}

/// `true` for a timeout-class error, the only kind the deadline projection changes.
pub fn is_timeout(error: &McpError) -> bool {
    *error.kind() == McpErrorKind::Timeout
}
