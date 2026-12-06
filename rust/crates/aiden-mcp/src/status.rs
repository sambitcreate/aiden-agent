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
                    connected: false,
                    tool_count: 0,
                    tools: Vec::new(),
                    server_capabilities,
                    error: Some(error.message().to_owned()),
                });
            }
        }
    } else {
        Vec::new()
    };
    assert_current()?;
    let names = tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).map(str::to_owned).collect();
    Ok(McpStatusView { connected: true, tool_count: tools.len(), tools: names, server_capabilities, error: None })
}

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::rpc::McpFuture;

struct ConnectionAttempt {
    cancelled: AtomicBool,
    close: Arc<dyn Fn() -> McpFuture<'static, ()> + Send + Sync>,
}

/// `GenerationBoundConnectionAttempts`: one generation-bound connect/use/close cycle per server,
/// so a status document a disconnect superseded can never be returned to a replacement.
pub struct GenerationBoundConnectionAttempts<T> {
    generations: Arc<Mutex<HashMap<String, u64>>>,
    attempts: Mutex<HashMap<String, Vec<Arc<ConnectionAttempt>>>>,
    closed: AtomicBool,
    _value: std::marker::PhantomData<fn() -> T>,
}

impl<T: Send + Sync + 'static> Default for GenerationBoundConnectionAttempts<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send + Sync + 'static> GenerationBoundConnectionAttempts<T> {
    /// No attempts and no generations yet.
    pub fn new() -> Self {
        Self {
            generations: Arc::new(Mutex::new(HashMap::new())),
            attempts: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            _value: std::marker::PhantomData,
        }
    }

    /// The current generation for `id`; `disconnect` advances it.
    pub fn generation(&self, id: &str) -> u64 {
        self.generations.lock().unwrap_or_else(PoisonError::into_inner).get(id).copied().unwrap_or(0)
    }

    fn advance(&self, id: &str) -> u64 {
        let mut generations = self.generations.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = generations.entry(id.to_owned()).or_insert(0);
        *entry += 1;
        *entry
    }

    /// Run `connect` and then `use` under one generation; a disconnect during either cancels it.
    pub async fn run<R>(
        &self,
        id: &str,
        expected_generation: u64,
        create: impl FnOnce() -> T,
        connect: impl FnOnce(Arc<T>, Arc<dyn Fn() -> bool + Send + Sync>) -> McpFuture<'static, Result<(), McpError>>,
        use_value: impl FnOnce(Arc<T>, Arc<dyn Fn() -> bool + Send + Sync>) -> McpFuture<'static, Result<R, McpError>>,
        close: impl Fn(Arc<T>) -> McpFuture<'static, ()> + Send + Sync + 'static,
    ) -> Result<R, McpError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(McpError::io("MCP connection attempts are shut down."));
        }
        if expected_generation != self.generation(id) {
            return Err(McpError::io("The MCP connection was superseded."));
        }
        let value = Arc::new(create());
        let attempt = Arc::new(ConnectionAttempt {
            cancelled: AtomicBool::new(false),
            close: {
                let value = value.clone();
                let close = Arc::new(close);
                Arc::new(move || close(value.clone()))
            },
        });
        self.attempts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id.to_owned())
            .or_default()
            .push(attempt.clone());
        let current = {
            let attempt = attempt.clone();
            let self_generations = self.generations.clone();
            let id = id.to_owned();
            Arc::new(move || {
                !attempt.cancelled.load(Ordering::SeqCst)
                    && expected_generation
                        == self_generations
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .get(&id)
                            .copied()
                            .unwrap_or(0)
            }) as Arc<dyn Fn() -> bool + Send + Sync>
        };
        let result = async {
            if !current() {
                return Err(McpError::io("The MCP connection was superseded."));
            }
            connect(value.clone(), current.clone()).await?;
            if !current() {
                return Err(McpError::io("The MCP connection was superseded."));
            }
            let result = use_value(value.clone(), current.clone()).await?;
            if !current() {
                return Err(McpError::io("The MCP connection was superseded."));
            }
            Ok(result)
        }
        .await;
        attempt.cancelled.store(true, Ordering::SeqCst);
        (attempt.close)().await;
        let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(records) = attempts.get_mut(id) {
            records.retain(|record| !Arc::ptr_eq(record, &attempt));
            if records.is_empty() {
                attempts.remove(id);
            }
        }
        result
    }

    /// Supersede the generation and close every in-flight attempt.
    pub async fn disconnect(&self, id: &str) {
        self.advance(id);
        let records: Vec<Arc<ConnectionAttempt>> = {
            let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
            attempts.remove(id).unwrap_or_default()
        };
        let close_futures: Vec<McpFuture<'static, ()>> = records
            .iter()
            .map(|record| {
                record.cancelled.store(true, Ordering::SeqCst);
                (record.close)()
            })
            .collect();
        futures_util::future::join_all(close_futures).await;
    }

    /// Close every attempt and refuse later ones (application shutdown).
    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let ids: Vec<String> = self.attempts.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
        for id in ids {
            self.disconnect(&id).await;
        }
    }
}
