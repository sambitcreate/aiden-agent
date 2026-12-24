//! `main/services/mcp-config-lease.ts`: main-owned per-server epoch fences. Invalidation aborts
//! every holder of the old epoch synchronously; acquiring the next epoch never revives an old lease.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};

use crate::exposure::mcp_server_exposure;
use crate::server::{McpServer, McpTransport};

const MAX_SERVER_ID_CHARS: usize = 256;
const INVALIDATED: &str = "MCP server configuration changed.";

fn valid_server_id(server_id: &str) -> bool {
    !server_id.is_empty() && server_id.chars().count() <= MAX_SERVER_ID_CHARS && !server_id.contains('\0')
}

/// `AbortSignal`-like cancellation shared by every holder of one epoch.
#[derive(Clone, Default)]
pub struct LeaseSignal {
    inner: Arc<Mutex<LeaseSignalState>>,
}

impl std::fmt::Debug for LeaseSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LeaseSignal").field("aborted", &self.aborted()).finish()
    }
}

#[derive(Default)]
struct LeaseSignalState {
    aborted: bool,
    listeners: Vec<Arc<dyn Fn() + Send + Sync>>,
}

impl LeaseSignal {
    /// Whether the epoch was invalidated.
    pub fn aborted(&self) -> bool {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).aborted
    }

    /// Register a synchronous observer (called on the invalidating thread).
    pub fn on_abort(&self, listener: impl Fn() + Send + Sync + 'static) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if state.aborted {
            drop(state);
            listener();
            return;
        }
        state.listeners.push(Arc::new(listener));
    }

    fn abort(&self) {
        let listeners = {
            let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if state.aborted {
                return;
            }
            state.aborted = true;
            state.listeners.clone()
        };
        for listener in listeners {
            listener();
        }
    }
}

/// `McpConfigurationLease`.
#[derive(Debug, Clone)]
pub struct McpConfigurationLease {
    /// Configured server id.
    pub server_id: String,
    /// Epoch this lease belongs to.
    pub epoch: u64,
    /// Aborted when the epoch is invalidated.
    pub signal: LeaseSignal,
    registry: Arc<Mutex<BTreeMap<String, LeaseEntry>>>,
}

#[derive(Debug, Clone)]
struct LeaseEntry {
    epoch: u64,
    signal: LeaseSignal,
}

impl McpConfigurationLease {
    /// Synchronous fence for the instruction immediately before raw dispatch.
    pub fn assert_current(&self) -> Result<(), String> {
        let current = self.registry.lock().unwrap_or_else(PoisonError::into_inner).get(&self.server_id).cloned();
        match current {
            Some(entry) if entry.epoch == self.epoch && !self.signal.aborted() => Ok(()),
            _ => Err(INVALIDATED.to_owned()),
        }
    }
}

type InvalidationListener = Arc<dyn Fn(&str) + Send + Sync>;

/// `McpConfigurationLeaseRegistry`.
#[derive(Clone, Default)]
pub struct McpConfigurationLeaseRegistry {
    entries: Arc<Mutex<BTreeMap<String, LeaseEntry>>>,
    invalidation_listeners: Arc<Mutex<Vec<InvalidationListener>>>,
}

impl std::fmt::Debug for McpConfigurationLeaseRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpConfigurationLeaseRegistry").field("entries", &self.entries).finish_non_exhaustive()
    }
}

impl McpConfigurationLeaseRegistry {
    /// A fresh registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// `onInvalidate`: call `listener` with the server id after each invalidation, once the old epoch
    /// is aborted (on the invalidating thread). It stays registered for the registry's life.
    pub fn on_invalidate(&self, listener: impl Fn(&str) + Send + Sync + 'static) {
        self.invalidation_listeners.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::new(listener));
    }

    fn entry(&self, server_id: &str) -> Result<LeaseEntry, String> {
        if !valid_server_id(server_id) {
            return Err("Invalid MCP server configuration lease identity.".to_owned());
        }
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(entries
            .entry(server_id.to_owned())
            .or_insert_with(|| LeaseEntry { epoch: 1, signal: LeaseSignal::default() })
            .clone())
    }

    /// Acquire the current epoch for `server_id`.
    pub fn acquire(&self, server_id: &str) -> Result<McpConfigurationLease, String> {
        let entry = self.entry(server_id)?;
        Ok(McpConfigurationLease {
            server_id: server_id.to_owned(),
            epoch: entry.epoch,
            signal: entry.signal,
            registry: self.entries.clone(),
        })
    }

    /// Invalidate every holder of the current epoch and publish the next one.
    pub fn invalidate(&self, server_id: &str) -> Result<(), String> {
        let entry = self.entry(server_id)?;
        if entry.epoch >= i64::MAX as u64 {
            return Err("MCP server configuration epoch was exhausted.".to_owned());
        }
        {
            let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            entries.insert(server_id.to_owned(), LeaseEntry { epoch: entry.epoch + 1, signal: LeaseSignal::default() });
        }
        entry.signal.abort();
        let listeners = self.invalidation_listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener(server_id);
        }
        Ok(())
    }

    /// Exhaust the epoch to test the guard (the TS test assigns `Number.MAX_SAFE_INTEGER` directly).
    pub fn set_epoch_for_test(&self, server_id: &str, epoch: u64) {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.insert(server_id.to_owned(), LeaseEntry { epoch, signal: LeaseSignal::default() });
    }
}

thread_local! {
    static DEFAULT_REGISTRY: McpConfigurationLeaseRegistry = McpConfigurationLeaseRegistry::new();
}

/// `mcpConfigurationLeases`: the process-wide default registry.
pub fn mcp_configuration_leases() -> McpConfigurationLeaseRegistry {
    DEFAULT_REGISTRY.with(Clone::clone)
}

/// `withMcpConfigurationPublication`: fence leases on both sides of a successful publication.
pub async fn with_mcp_configuration_publication<T, F, Fut>(
    registry: &McpConfigurationLeaseRegistry,
    server_id: &str,
    publish: F,
) -> Result<T, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    registry.invalidate(server_id)?;
    let result = publish().await;
    registry.invalidate(server_id)?;
    Ok(result)
}

/// The credential-relevant runtime connection snapshot (`mcpCredentialConnectionSnapshot`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpRuntimeConnectionSnapshot {
    /// Persisted JSON of the credential-relevant fields, in `JSON.stringify` order.
    value: Value,
}

/// `mcpRuntimeConnectionSnapshot`: what a live connection must match to stay current.
pub fn mcp_runtime_connection_snapshot(server: &McpServer) -> McpRuntimeConnectionSnapshot {
    let mut object = Object::new();
    object.insert("id".to_owned(), Value::from(server.id.as_str()));
    object.insert("transport".to_owned(), Value::from(server.transport.as_str()));
    if server.transport == McpTransport::Stdio {
        object.insert("command".to_owned(), server.command.as_deref().map_or(Value::Null, Value::from));
        object
            .insert("args".to_owned(), Value::Array(server.args.iter().map(|arg| Value::from(arg.as_str())).collect()));
        let mut env = Object::new();
        for (key, value) in &server.env {
            env.insert(key.clone(), Value::from(value.as_str()));
        }
        object.insert("env".to_owned(), Value::Object(env));
    } else {
        object.insert("url".to_owned(), server.url.as_deref().map_or(Value::Null, Value::from));
        let mut headers = Object::new();
        for (key, value) in &server.headers {
            headers.insert(key.clone(), Value::from(value.as_str()));
        }
        object.insert("headers".to_owned(), Value::Object(headers));
        object.insert("oauth".to_owned(), Value::Bool(server.oauth));
        object.insert(
            "authServerMetadataUrl".to_owned(),
            server.auth_server_metadata_url.as_deref().map_or(Value::Null, Value::from),
        );
        object.insert("oauthClientId".to_owned(), server.oauth_client_id.as_deref().map_or(Value::Null, Value::from));
        object.insert("authProvider".to_owned(), server.auth_provider.as_deref().map_or(Value::Null, Value::from));
    }
    object.insert("name".to_owned(), Value::from(server.name.as_str()));
    if let Some(description) = &server.description {
        object.insert("description".to_owned(), Value::from(description.as_str()));
    }
    object.insert("enabled".to_owned(), Value::Bool(server.enabled));
    let exposure = mcp_server_exposure(Some(server.exposure));
    if exposure.as_str() != "auto" {
        object.insert("exposure".to_owned(), Value::from(exposure.as_str()));
    }
    let mut hidden: Vec<String> = server.hidden_tools.clone();
    hidden.sort();
    hidden.dedup();
    if !hidden.is_empty() {
        object.insert("hiddenTools".to_owned(), Value::Array(hidden.iter().map(|t| Value::from(t.as_str())).collect()));
    }
    McpRuntimeConnectionSnapshot { value: Value::Object(object) }
}

/// `sameMcpRuntimeConnection`.
pub fn same_mcp_runtime_connection(
    left: Option<&McpRuntimeConnectionSnapshot>,
    right: Option<&McpRuntimeConnectionSnapshot>,
) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => aiden_json::to_string(&left.value) == aiden_json::to_string(&right.value),
        _ => false,
    }
}

/// `invalidateChangedMcpConfigurationLeases`: invalidate only servers whose runtime authority changed.
pub fn invalidate_changed_mcp_configuration_leases(
    previous: &[McpServer],
    current: &[McpServer],
    registry: &McpConfigurationLeaseRegistry,
) -> Result<(), String> {
    let mut ids: Vec<&String> = previous.iter().map(|server| &server.id).collect();
    for server in current {
        if !ids.contains(&&server.id) {
            ids.push(&server.id);
        }
    }
    for server_id in ids {
        let left = previous.iter().find(|server| &server.id == server_id).map(mcp_runtime_connection_snapshot);
        let right = current.iter().find(|server| &server.id == server_id).map(mcp_runtime_connection_snapshot);
        if !same_mcp_runtime_connection(left.as_ref(), right.as_ref()) {
            registry.invalidate(server_id)?;
        }
    }
    Ok(())
}
