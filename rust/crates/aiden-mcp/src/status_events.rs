//! `main/services/mcp-status-events.ts`: live per-server MCP status for Settings, fed by the
//! connection cache lifecycle, discovery results and failures. Main pushes each change; nothing
//! polls. Payloads stay small: no tool names, no raw errors past a cap.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};

use crate::connection::ConnectionLifecycleEvent;

/// A pushed-status listener.
type StatusListener = Arc<dyn Fn(&McpLiveStatus) + Send + Sync>;

/// `MCP_TOOL_SUMMARY_LIMITS`.
pub struct McpToolSummaryLimits {
    /// At most this many tools.
    pub count: usize,
    /// Name characters.
    pub name_chars: usize,
    /// Title characters.
    pub title_chars: usize,
}

/// `MCP_TOOL_SUMMARY_LIMITS`.
pub const MCP_TOOL_SUMMARY_LIMITS: McpToolSummaryLimits =
    McpToolSummaryLimits { count: 512, name_chars: 256, title_chars: 128 };

/// `McpToolSummary`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpToolSummary {
    /// Raw remote tool name.
    pub name: String,
    /// Display title, if the server sent one.
    pub title: Option<String>,
    /// True for a tool that only looks things up: the server's `readOnlyHint` and Aiden's own name
    /// check agree. False when it can make changes; absent when the server sends no hint.
    pub read_only: Option<bool>,
}

/// `McpLiveState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpLiveState {
    /// An attempt is running.
    Connecting,
    /// The server answered.
    Connected,
    /// The last attempt failed.
    Failed,
    /// The connection ended without an error.
    Closed,
}

impl McpLiveState {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Failed => "failed",
            Self::Closed => "closed",
        }
    }
}

/// `McpLiveStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpLiveStatus {
    /// Server id.
    pub server_id: String,
    /// Live state.
    pub state: Option<McpLiveState>,
    /// Bounded error text.
    pub error: Option<String>,
    /// Tool count from the last discovery.
    pub tool_count: Option<usize>,
    /// Inventory revision (`toolsRevision`).
    pub tools_revision: Option<String>,
    /// The server advertises resources.
    pub resources: bool,
    /// Stored sign-in is no longer usable.
    pub needs_sign_in: bool,
    /// The server was removed.
    pub removed: bool,
}

impl McpLiveStatus {
    fn of(server_id: &str, state: McpLiveState) -> Self {
        Self { server_id: server_id.to_owned(), state: Some(state), ..Self::default() }
    }
}

/// Why stored OAuth tokens can no longer be used without a fresh sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAuthFailure {
    /// No usable tokens.
    NeedsSignIn,
    /// The refresh was rejected.
    InvalidGrant,
}

const MAX_ERROR_CHARS: usize = 280;

fn error_text(error: &str) -> String {
    let line: String = error.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = if line.is_empty() { "Connection failed.".to_owned() } else { line };
    if line.encode_utf16().count() > MAX_ERROR_CHARS {
        let cut: String = line.chars().take(MAX_ERROR_CHARS - 1).collect();
        format!("{cut}…")
    } else {
        line
    }
}

fn tool_summaries(tools: &[McpToolSummary]) -> Vec<McpToolSummary> {
    tools
        .iter()
        .take(MCP_TOOL_SUMMARY_LIMITS.count)
        .filter_map(|tool| {
            if tool.name.is_empty() || tool.name.encode_utf16().count() > MCP_TOOL_SUMMARY_LIMITS.name_chars {
                return None;
            }
            let shown = tool
                .title
                .as_deref()
                .map(|title| title.split_whitespace().collect::<Vec<_>>().join(" "))
                .map(|title| title.chars().take(MCP_TOOL_SUMMARY_LIMITS.title_chars).collect::<String>())
                .filter(|title| !title.is_empty());
            Some(McpToolSummary { name: tool.name.clone(), title: shown, read_only: tool.read_only })
        })
        .collect()
}

fn tools_revision(tools: &[McpToolSummary]) -> String {
    let array = Value::Array(
        tools
            .iter()
            .map(|tool| {
                let mut object = Object::new();
                object.insert("name".to_owned(), Value::from(tool.name.as_str()));
                if let Some(title) = &tool.title {
                    object.insert("title".to_owned(), Value::from(title.as_str()));
                }
                if let Some(read_only) = tool.read_only {
                    object.insert("readOnly".to_owned(), Value::Bool(read_only));
                }
                Value::Object(object)
            })
            .collect(),
    );
    sha256_hex(aiden_json::to_string(&array).as_bytes())[..16].to_owned()
}

fn inventory_fields(previous: Option<&McpLiveStatus>) -> McpLiveStatus {
    let mut status = McpLiveStatus::default();
    if let Some(previous) = previous {
        status.tool_count = previous.tool_count;
        status.tools_revision = previous.tools_revision.clone();
        status.resources = previous.resources;
    }
    status
}

fn same(left: Option<&McpLiveStatus>, right: &McpLiveStatus) -> bool {
    left.is_some_and(|left| {
        left.state == right.state
            && left.error == right.error
            && left.tool_count == right.tool_count
            && left.tools_revision == right.tools_revision
            && left.resources == right.resources
            && left.needs_sign_in == right.needs_sign_in
    })
}

/// `McpLiveStatusRegistry`.
#[derive(Clone, Default)]
pub struct McpLiveStatusRegistry {
    statuses: Arc<Mutex<BTreeMap<String, McpLiveStatus>>>,
    auth_failures: Arc<Mutex<BTreeMap<String, McpAuthFailure>>>,
    tool_lists: Arc<Mutex<BTreeMap<String, Vec<McpToolSummary>>>>,
    listeners: Arc<Mutex<Vec<StatusListener>>>,
}

impl McpLiveStatusRegistry {
    /// A fresh registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribe to every pushed status; call [`McpStatusSubscription::unsubscribe`] to stop.
    pub fn subscribe(&self, listener: impl Fn(&McpLiveStatus) + Send + Sync + 'static) -> McpStatusSubscription {
        let listener: StatusListener = Arc::new(listener);
        let index = {
            let mut listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner);
            listeners.push(listener);
            listeners.len() - 1
        };
        McpStatusSubscription { listeners: self.listeners.clone(), index }
    }

    /// Every current status, copied.
    pub fn snapshot(&self) -> Vec<McpLiveStatus> {
        self.statuses.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    /// One server's status, copied.
    pub fn get(&self, server_id: &str) -> Option<McpLiveStatus> {
        self.statuses.lock().unwrap_or_else(PoisonError::into_inner).get(server_id).cloned()
    }

    /// A connection attempt started.
    pub fn connecting(&self, server_id: &str) {
        let previous = self.get(server_id);
        let mut status = inventory_fields(previous.as_ref());
        status.server_id = server_id.to_owned();
        status.state = Some(McpLiveState::Connecting);
        self.publish(status);
    }

    /// The server answered.
    pub fn connected(&self, server_id: &str) {
        let previous = self.get(server_id);
        let mut status = inventory_fields(previous.as_ref());
        status.server_id = server_id.to_owned();
        status.state = Some(McpLiveState::Connected);
        self.publish(status);
    }

    /// A discovery finished.
    pub fn inventory(&self, server_id: &str, tool_count: usize, resources: bool, tools: Option<&[McpToolSummary]>) {
        if let Some(tools) = tools {
            self.tool_lists
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(server_id.to_owned(), tool_summaries(tools));
        }
        let summaries = self.tool_lists.lock().unwrap_or_else(PoisonError::into_inner).get(server_id).cloned();
        let mut status = McpLiveStatus::of(server_id, McpLiveState::Connected);
        status.tool_count = Some(tool_count);
        if let Some(summaries) = &summaries {
            status.tools_revision = Some(tools_revision(summaries));
        }
        status.resources = resources;
        self.publish(status);
    }

    /// Last-known tools from the persisted catalog, before any live connection. Keeps the current
    /// state (`closed` when there is none) and never claims `connected` or replaces a live list.
    pub fn hydrate(&self, server_id: &str, tool_count: usize, resources: bool, tools: &[McpToolSummary]) {
        let previous = self.get(server_id);
        if previous.as_ref().is_some_and(|previous| previous.state == Some(McpLiveState::Connected)) {
            return;
        }
        let summaries = {
            let mut lists = self.tool_lists.lock().unwrap_or_else(PoisonError::into_inner);
            if lists.contains_key(server_id) {
                return;
            }
            let summaries = tool_summaries(tools);
            lists.insert(server_id.to_owned(), summaries.clone());
            summaries
        };
        let state = previous.as_ref().and_then(|previous| previous.state).unwrap_or(McpLiveState::Closed);
        let mut status = McpLiveStatus::of(server_id, state);
        status.error = previous.and_then(|previous| previous.error);
        status.tool_count = Some(tool_count);
        status.tools_revision = Some(tools_revision(&summaries));
        status.resources = resources;
        self.publish(status);
    }

    /// The last attempt failed.
    pub fn failed(&self, server_id: &str, error: &str) {
        let mut status = McpLiveStatus::of(server_id, McpLiveState::Failed);
        status.error = Some(error_text(error));
        self.publish(status);
    }

    /// The connection ended without an error (idle close, disconnect, transport loss).
    pub fn closed(&self, server_id: &str) {
        let previous = self.get(server_id);
        let Some(previous) = previous else { return };
        if previous.state == Some(McpLiveState::Closed) || previous.state == Some(McpLiveState::Failed) {
            return;
        }
        let mut status = inventory_fields(Some(&previous));
        status.server_id = server_id.to_owned();
        status.state = Some(McpLiveState::Closed);
        self.publish(status);
    }

    /// The server was removed: drop everything and tell the renderer once.
    pub fn forget(&self, server_id: &str) {
        self.tool_lists.lock().unwrap_or_else(PoisonError::into_inner).remove(server_id);
        let had = self.statuses.lock().unwrap_or_else(PoisonError::into_inner).remove(server_id).is_some();
        let had_auth = self.auth_failures.lock().unwrap_or_else(PoisonError::into_inner).remove(server_id).is_some();
        if had || had_auth {
            let mut status = McpLiveStatus::of(server_id, McpLiveState::Closed);
            status.removed = true;
            self.emit(status);
        }
    }

    /// A stored sign-in stopped working.
    pub fn auth_failure(&self, server_id: &str, reason: McpAuthFailure) {
        {
            let mut failures = self.auth_failures.lock().unwrap_or_else(PoisonError::into_inner);
            if failures.get(server_id) == Some(&reason) {
                return;
            }
            failures.insert(server_id.to_owned(), reason);
        }
        self.republish(server_id);
    }

    /// A background connection reached the authorization redirect.
    pub fn background_sign_in_required(&self, server_id: &str, had_stored_sign_in: bool) {
        if had_stored_sign_in {
            self.auth_failure(server_id, McpAuthFailure::NeedsSignIn);
        }
    }

    /// The server signed in again.
    pub fn clear_auth_failure(&self, server_id: &str) {
        if self.auth_failures.lock().unwrap_or_else(PoisonError::into_inner).remove(server_id).is_none() {
            return;
        }
        self.republish(server_id);
    }

    /// The full remote tool list from the last discovery (hidden tools included), for Settings.
    pub fn tools(&self, server_id: &str) -> Option<Vec<McpToolSummary>> {
        self.tool_lists.lock().unwrap_or_else(PoisonError::into_inner).get(server_id).cloned()
    }

    /// Whether stored sign-in is unusable.
    pub fn needs_sign_in(&self, server_id: &str) -> bool {
        self.auth_failures.lock().unwrap_or_else(PoisonError::into_inner).contains_key(server_id)
    }

    fn republish(&self, server_id: &str) {
        let current = self.get(server_id).unwrap_or_else(|| McpLiveStatus::of(server_id, McpLiveState::Closed));
        let mut next = current;
        next.needs_sign_in = false;
        self.publish(next);
    }

    fn publish(&self, status: McpLiveStatus) {
        let mut next = status;
        next.needs_sign_in =
            self.auth_failures.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&next.server_id);
        {
            let statuses = self.statuses.lock().unwrap_or_else(PoisonError::into_inner);
            if same(statuses.get(&next.server_id), &next) {
                return;
            }
        }
        self.statuses.lock().unwrap_or_else(PoisonError::into_inner).insert(next.server_id.clone(), next.clone());
        self.emit(next);
    }

    fn emit(&self, status: McpLiveStatus) {
        let listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            // A broken subscriber must never break connection bookkeeping.
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(&status))));
        }
    }
}

/// One live-status subscription.
pub struct McpStatusSubscription {
    listeners: Arc<Mutex<Vec<StatusListener>>>,
    index: usize,
}

impl McpStatusSubscription {
    /// Stop listening.
    pub fn unsubscribe(&self) {
        if let Some(slot) = self.listeners.lock().unwrap_or_else(PoisonError::into_inner).get_mut(self.index) {
            *slot = Arc::new(|_| {});
        }
    }
}

/// `recordMcpConnectionLifecycle`: the connection-cache observer.
pub fn record_mcp_connection_lifecycle(
    registry: &McpLiveStatusRegistry,
    server_id: &str,
    event: &ConnectionLifecycleEvent,
) {
    match event {
        ConnectionLifecycleEvent::Connecting => registry.connecting(server_id),
        ConnectionLifecycleEvent::Connected => registry.connected(server_id),
        ConnectionLifecycleEvent::Failed(error) => registry.failed(server_id, error),
        ConnectionLifecycleEvent::Closed => registry.closed(server_id),
    }
}
