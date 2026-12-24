//! Isolated subagent MCP client lifecycle, credential redaction, and structured-content bounding
//! (1:1 port of `main/services/subagents/subagent-mcp-client-core.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_mcp::exposure::mcp_tool_visible_to_model;
use aiden_mcp::inventory::{McpOutputSchemaMode, McpToolCallGuard, read_guarded_mcp_inventory};
use aiden_mcp::rpc::{McpError, McpRequester as _};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagents::effect_v2::McpToolCallNotSentError;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::abort::CancellationReasonExt;

use crate::mcp::credential_core::{SubagentMcpCredentialBoundary, SubagentMcpCredentialRedactor};
use crate::mcp::read::{FenceFn, SubagentMcpClientPort, SubagentMcpRemoteTool};

pub const SUBAGENT_MCP_REQUEST_TIMEOUT_MS: u64 = 30_000;
pub const SUBAGENT_MCP_CLIENT_CLOSE_GRACE_MS: u64 = 2_000;
pub const MAX_SUBAGENT_MCP_CLIENT_REDACTORS: usize = 512;
pub const MAX_CHILD_STRUCTURED_BYTES: usize = 256 * 1024;
const MAX_STRUCTURED_NODES: usize = 4_096;
const MAX_STRUCTURED_DEPTH: usize = 32;
const MAX_INVENTORY_PAGES: usize = 32;

#[derive(Debug, Clone)]
pub struct IsolatedMcpRequestOptions {
    pub signal: CancellationToken,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ListToolsPage {
    pub tools: Vec<SubagentMcpRemoteTool>,
    pub next_cursor: Option<String>,
}

/// One isolated MCP client connection (`IsolatedSubagentMcpClient`).
#[async_trait]
pub trait IsolatedSubagentMcpClient: Send + Sync {
    fn inventory_revision(&self) -> u64 {
        0
    }
    async fn connect(
        &self,
        transport: Box<dyn std::any::Any + Send>,
        options: IsolatedMcpRequestOptions,
    ) -> Result<(), String>;
    async fn close(&self) -> Result<(), String>;
    async fn list_tools(
        &self,
        cursor: Option<String>,
        options: IsolatedMcpRequestOptions,
    ) -> Result<ListToolsPage, String>;
    async fn call_tool(
        &self,
        name: &str,
        arguments: Object,
        options: IsolatedMcpRequestOptions,
        before_send: FenceFn,
    ) -> Result<Value, String>;
}

/// The adapter the MCP manager builds over the real MCP client (`connectMcpClient`,
/// `listMcpToolPage`, `callMcpTool`): what a child's isolated connection runs on.
pub struct McpClientIsolatedAdapter {
    inner: Arc<aiden_mcp::rpc::McpClient>,
    inventory_revision: Arc<std::sync::atomic::AtomicU64>,
}

impl McpClientIsolatedAdapter {
    /// TS `isolatedSubagentMcpClient(client)`: each `tools/list_changed` notification bumps the
    /// inventory revision, which withdraws the guard of every earlier listing.
    pub fn new(inner: Arc<aiden_mcp::rpc::McpClient>) -> Self {
        let inventory_revision = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let revision = Arc::clone(&inventory_revision);
        inner.on_notification(
            aiden_mcp::inventory::MCP_TOOL_LIST_CHANGED,
            Arc::new(move |_| {
                revision.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        );
        Self { inner, inventory_revision }
    }
}

#[async_trait]
impl IsolatedSubagentMcpClient for McpClientIsolatedAdapter {
    fn inventory_revision(&self) -> u64 {
        self.inventory_revision.load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn connect(
        &self,
        transport: Box<dyn std::any::Any + Send>,
        _options: IsolatedMcpRequestOptions,
    ) -> Result<(), String> {
        let transport = transport
            .downcast::<Arc<dyn aiden_mcp::rpc::Transport>>()
            .map_err(|_| "Invalid isolated MCP transport.".to_owned())?;
        self.inner.connect(*transport).await.map_err(|e| e.to_string())
    }

    async fn list_tools(
        &self,
        cursor: Option<String>,
        options: IsolatedMcpRequestOptions,
    ) -> Result<ListToolsPage, String> {
        let params = cursor.map(|c| {
            let mut obj = Object::new();
            obj.insert("cursor", Value::from(c));
            Value::Object(obj)
        });
        let call_opts = aiden_mcp::rpc::CallOptions {
            timeout_ms: Some(options.timeout_ms),
            ..aiden_mcp::rpc::CallOptions::default()
        };
        let val = self.inner.request("tools/list", params, call_opts).await.map_err(|e| e.to_string())?;
        let next_cursor = val.get("nextCursor").and_then(Value::as_str).map(str::to_owned);
        let tools = val
            .get("tools")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    // An MCP App's app-only tools are for the app, never a helper's model either.
                    .filter(|item| mcp_tool_visible_to_model(item))
                    .filter_map(|item| {
                        let name = item.get("name").and_then(Value::as_str)?.to_owned();
                        Some(SubagentMcpRemoteTool {
                            name,
                            description: item.get("description").and_then(Value::as_str).map(str::to_owned),
                            input_schema: item.get("inputSchema").cloned(),
                            output_schema: item.get("outputSchema").cloned(),
                            annotations: item.get("annotations").cloned(),
                            execution: item.get("execution").cloned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ListToolsPage { tools, next_cursor })
    }

    async fn call_tool(
        &self,
        name: &str,
        arguments: Object,
        options: IsolatedMcpRequestOptions,
        before_send: FenceFn,
    ) -> Result<Value, String> {
        let mut params = Object::new();
        params.insert("name", Value::from(name));
        params.insert("arguments", Value::Object(arguments));
        // `mcpToolSendGuard`: the fence runs at every dispatch of this `tools/call` (the remote
        // transport re-runs it before the retry after a 401 refresh), never before credentials
        // resolve.
        let fence: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync> =
            Arc::new(move || before_send().map_err(McpError::io));
        let call_opts = aiden_mcp::rpc::CallOptions {
            timeout_ms: Some(options.timeout_ms),
            before_send: Some(fence),
            ..aiden_mcp::rpc::CallOptions::default()
        };
        self.inner.request("tools/call", Some(Value::Object(params)), call_opts).await.map_err(|e| e.to_string())
    }

    async fn close(&self) -> Result<(), String> {
        self.inner.close().await.map_err(|e| e.to_string())
    }
}

pub trait SubagentMcpConfigurationLease: Send + Sync {
    fn signal(&self) -> CancellationToken;
    fn assert_current(&self) -> Result<(), String>;
}

pub type RegisterRedactorFn = Arc<dyn Fn(SubagentMcpCredentialRedactor) -> Result<(), String> + Send + Sync>;

pub struct MakeTransportOptions {
    pub force_no_redirect: bool,
    pub register_credential_redactor: RegisterRedactorFn,
}

#[async_trait]
pub trait IsolatedSubagentMcpClientDependencies: Send + Sync {
    fn create_client(&self) -> Arc<dyn IsolatedSubagentMcpClient>;
    async fn resolve_auth(
        &self,
        server: &McpServer,
        active: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<McpServer, String>;
    async fn resolve_credential_boundary(
        &self,
        server: &McpServer,
        signal: &CancellationToken,
    ) -> Result<SubagentMcpCredentialBoundary, String>;
    fn make_transport(
        &self,
        server: &McpServer,
        active: Arc<dyn Fn() -> bool + Send + Sync>,
        options: MakeTransportOptions,
    ) -> Result<Box<dyn std::any::Any + Send>, String>;
    async fn with_configured(
        &self,
        server: &McpServer,
        active: Arc<dyn Fn() -> bool + Send + Sync>,
        operation: Pin<Box<dyn Future<Output = Result<Box<dyn std::any::Any + Send>, String>> + Send>>,
    ) -> Result<Box<dyn std::any::Any + Send>, String>;
    fn report_output_schema_diagnostic(&self, _diagnostic: &str) {}
}

struct CopyState {
    nodes: usize,
    bytes: usize,
}

fn copy_bounded_json(value: &Value, state: &mut CopyState, depth: usize) -> Option<Value> {
    if depth > MAX_STRUCTURED_DEPTH {
        return None;
    }
    state.nodes += 1;
    if state.nodes > MAX_STRUCTURED_NODES {
        return None;
    }
    match value {
        Value::Null => {
            state.bytes += 4;
            if state.bytes > MAX_CHILD_STRUCTURED_BYTES { None } else { Some(Value::Null) }
        }
        Value::Bool(b) => {
            state.bytes += if *b { 4 } else { 5 };
            if state.bytes > MAX_CHILD_STRUCTURED_BYTES { None } else { Some(Value::Bool(*b)) }
        }
        Value::Number(n) => {
            if !n.is_finite() {
                return None;
            }
            let s = aiden_json::to_string(value);
            state.bytes += s.len();
            if state.bytes > MAX_CHILD_STRUCTURED_BYTES { None } else { Some(Value::Number(*n)) }
        }
        Value::String(s) => {
            state.bytes += s.len() + 2;
            if state.bytes > MAX_CHILD_STRUCTURED_BYTES { None } else { Some(Value::String(s.clone())) }
        }
        Value::Array(items) => {
            state.bytes += 2;
            if state.bytes > MAX_CHILD_STRUCTURED_BYTES {
                return None;
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(copy_bounded_json(item, state, depth + 1)?);
            }
            Some(Value::Array(out))
        }
        Value::Object(map) => {
            state.bytes += 2;
            if state.bytes > MAX_CHILD_STRUCTURED_BYTES {
                return None;
            }
            let mut out = Object::new();
            for (k, v) in map {
                state.bytes += k.len() + 3;
                if state.bytes > MAX_CHILD_STRUCTURED_BYTES {
                    return None;
                }
                out.insert(k.clone(), copy_bounded_json(v, state, depth + 1)?);
            }
            Some(Value::Object(out))
        }
    }
}

/// `redactStructuredContent`.
pub fn redact_structured_content(value: &Value, redact: &dyn Fn(&str) -> String) -> Option<Value> {
    let mut state = CopyState { nodes: 0, bytes: 0 };
    let copy = copy_bounded_json(value, &mut state, 0)?;
    fn walk(entry: Value, redact: &dyn Fn(&str) -> String) -> Value {
        match entry {
            Value::String(s) => Value::from(redact(s.as_str())),
            Value::Array(items) => Value::Array(items.into_iter().map(|i| walk(i, redact)).collect()),
            Value::Object(map) => {
                let mut out = Object::new();
                for (k, v) in map {
                    out.insert(redact(&k), walk(v, redact));
                }
                Value::Object(out)
            }
            other => other,
        }
    }
    Some(walk(copy, redact))
}

fn redact_text_result(result: Value, redact: &dyn Fn(&str) -> String) -> Value {
    let Value::Object(mut obj) = result else {
        return result;
    };
    if let Some(raw_structured) = obj.remove("structuredContent")
        && let Some(redacted) = redact_structured_content(&raw_structured, redact)
    {
        obj.insert("structuredContent", redacted);
    }
    if let Some(Value::Array(parts)) = obj.remove("content") {
        let new_parts: Vec<Value> = parts
            .into_iter()
            .map(|part| match part {
                Value::Object(mut p) => {
                    if p.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(text) = p.get("text").and_then(Value::as_str).map(str::to_owned)
                    {
                        p.insert("text", Value::from(redact(&text)));
                    }
                    Value::Object(p)
                }
                other => other,
            })
            .collect();
        obj.insert("content", Value::Array(new_parts));
    }
    Value::Object(obj)
}

fn assert_raw_request_current(
    lease: &dyn SubagentMcpConfigurationLease,
    signal: &CancellationToken,
) -> Result<(), String> {
    lease.assert_current()?;
    if let Some(reason) = signal.abort_reason() {
        return Err(reason);
    }
    Ok(())
}

struct IsolatedClientPort {
    server: McpServer,
    session_signal: CancellationToken,
    lease: Arc<dyn SubagentMcpConfigurationLease>,
    deps: Arc<dyn IsolatedSubagentMcpClientDependencies>,
    client: Arc<dyn IsolatedSubagentMcpClient>,
    credential_revision: String,
    redactors: Arc<Mutex<Vec<SubagentMcpCredentialRedactor>>>,
    call_guard: Arc<Mutex<Option<McpToolCallGuard>>>,
}

impl IsolatedClientPort {
    fn register_redactor(&self, redactor: SubagentMcpCredentialRedactor) -> Result<(), String> {
        let mut guard = self.redactors.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= MAX_SUBAGENT_MCP_CLIENT_REDACTORS {
            return Err("MCP credential redaction limit exceeded.".to_owned());
        }
        guard.push(redactor);
        Ok(())
    }

    fn apply_redactors(&self, text: &str) -> String {
        let redactors = self.redactors.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut out = text.to_owned();
        for r in &redactors {
            out = r(&out);
        }
        out
    }

    async fn dispatch(
        &self,
        tool_name: &str,
        args: Object,
        signal: &CancellationToken,
        first_send: Option<FenceFn>,
        before_retry: Option<FenceFn>,
        mutation: bool,
    ) -> Result<Value, String> {
        let guard = self.call_guard.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let attempted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let attempted_c = Arc::clone(&attempted);
        let lease_c = Arc::clone(&self.lease);
        let sig_c = signal.clone();
        let guard_c = guard.clone();
        let tn_c = tool_name.to_owned();

        let before_send: FenceFn = Arc::new(move || {
            assert_raw_request_current(lease_c.as_ref(), &sig_c)?;
            if let Some(ref g) = guard_c {
                g.assert_callable(&tn_c).map_err(|error| error.message().to_owned())?;
            }
            if attempted_c.load(std::sync::atomic::Ordering::SeqCst) {
                if let Some(ref br) = before_retry {
                    br()?;
                }
            } else if let Some(ref fs) = first_send {
                fs()?;
            }
            assert_raw_request_current(lease_c.as_ref(), &sig_c)?;
            attempted_c.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });

        let call_res: Result<Value, String> = async {
            assert_raw_request_current(self.lease.as_ref(), signal)?;
            if let Some(ref g) = guard {
                g.assert_callable(tool_name).map_err(|error| error.message().to_owned())?;
            }
            self.client
                .call_tool(
                    tool_name,
                    args,
                    IsolatedMcpRequestOptions { signal: signal.clone(), timeout_ms: SUBAGENT_MCP_REQUEST_TIMEOUT_MS },
                    before_send,
                )
                .await
        }
        .await;

        let result = match call_res {
            Ok(v) => v,
            Err(err) => {
                if mutation && !attempted.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(McpToolCallNotSentError(err).to_string());
                }
                return Err(err);
            }
        };

        let current = self.deps.resolve_credential_boundary(&self.server, signal).await?;
        if current.revision != self.credential_revision {
            return Err("MCP credential revision changed.".to_owned());
        }
        self.register_redactor(current.redactor())?;
        // Advisory: the call already ran, so a schema mismatch must not read as a failure to retry.
        if let Some(ref g) = guard
            && let Some(diag) = g
                .validate_result(tool_name, &result, McpOutputSchemaMode::Advisory)
                .map_err(|error| error.message().to_owned())?
        {
            self.deps.report_output_schema_diagnostic(&diag);
        }
        Ok(redact_text_result(result, &|t| self.apply_redactors(t)))
    }
}

#[async_trait]
impl SubagentMcpClientPort for IsolatedClientPort {
    fn credential_revision(&self) -> &str {
        &self.credential_revision
    }

    async fn credential_revision_is_current(&self, signal: &CancellationToken) -> Result<bool, String> {
        if let Some(reason) = signal.abort_reason() {
            return Err(reason);
        }
        let current = self.deps.resolve_credential_boundary(&self.server, signal).await?;
        if current.revision != self.credential_revision {
            return Ok(false);
        }
        self.register_redactor(current.redactor())?;
        Ok(true)
    }

    fn redact_credential_text(&self, text: &str) -> String {
        self.apply_redactors(text)
    }

    async fn list_tools(&self, signal: &CancellationToken) -> Result<Vec<SubagentMcpRemoteTool>, String> {
        if let Some(reason) = signal.abort_reason() {
            return Err(reason);
        }
        let revision = self.client.inventory_revision();
        let inventory_client = Arc::clone(&self.client);
        let assert_inventory: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync> = Arc::new(move || {
            if inventory_client.inventory_revision() != revision {
                return Err(McpError::io("MCP tool inventory changed."));
            }
            Ok(())
        });
        let read_assert_inventory = Arc::clone(&assert_inventory);
        let read = async move {
            let assert_inventory = read_assert_inventory;
            let mut tools = Vec::new();
            let mut cursor: Option<String> = None;
            let mut seen_cursors = HashSet::new();
            for _ in 0..MAX_INVENTORY_PAGES {
                assert_inventory()?;
                assert_raw_request_current(self.lease.as_ref(), signal).map_err(McpError::io)?;
                if let Some(reason) = self.session_signal.abort_reason().or_else(|| self.lease.signal().abort_reason())
                {
                    return Err(McpError::io(reason));
                }
                let page = self
                    .client
                    .list_tools(
                        cursor.clone(),
                        IsolatedMcpRequestOptions {
                            signal: signal.clone(),
                            timeout_ms: SUBAGENT_MCP_REQUEST_TIMEOUT_MS,
                        },
                    )
                    .await
                    .map_err(McpError::io)?;
                if !self.credential_revision_is_current(signal).await.map_err(McpError::io)? {
                    return Err(McpError::io("MCP credential revision changed."));
                }
                assert_inventory()?;
                tools.extend(page.tools);
                match page.next_cursor {
                    None => break,
                    Some(next) if next.is_empty() => break,
                    Some(next) => {
                        if !seen_cursors.insert(next.clone()) {
                            return Err(McpError::io("MCP tool inventory pagination cursor repeated."));
                        }
                        cursor = Some(next);
                    }
                }
            }
            tools
                .iter()
                .map(|tool| aiden_json::to_value(tool).map_err(|error| McpError::io(error.to_string())))
                .collect::<Result<Vec<Value>, McpError>>()
        };
        // TS `readGuardedMcpInventory(client, …, assertInventoryCurrent)`: the guard is bound to
        // this client's last complete listing, so a withdrawn or task-only tool is refused before
        // any authority is spent.
        let client_id = Arc::as_ptr(&self.client).cast::<()>() as usize;
        let inventory = read_guarded_mcp_inventory(client_id, read, assert_inventory)
            .await
            .map_err(|error| error.message().to_owned())?;
        let tools = inventory
            .tools
            .into_iter()
            .map(|tool| aiden_json::from_value(tool).map_err(|error| error.to_string()))
            .collect::<Result<Vec<SubagentMcpRemoteTool>, String>>()?;
        *self.call_guard.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(inventory.guard);
        Ok(tools)
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        args: Object,
        signal: &CancellationToken,
        before_effect: Option<FenceFn>,
        before_retry: Option<FenceFn>,
    ) -> Result<Value, String> {
        if !self.credential_revision_is_current(signal).await? {
            return Err("MCP credential revision changed.".to_owned());
        }
        self.dispatch(tool_name, args, signal, before_effect, before_retry, false).await
    }

    async fn call_tool_raw(
        &self,
        tool_name: &str,
        args: Object,
        signal: &CancellationToken,
        before_raw_bytes: FenceFn,
        before_retry: Option<FenceFn>,
    ) -> Result<Value, String> {
        self.dispatch(tool_name, args, signal, Some(before_raw_bytes), before_retry, true).await
    }
}

/// A client that never finishes closing holds its child up for at most the grace period.
async fn close_bounded(client: &dyn IsolatedSubagentMcpClient) {
    let grace = Duration::from_millis(SUBAGENT_MCP_CLIENT_CLOSE_GRACE_MS);
    tokio::time::timeout(grace, client.close()).await.ok();
}

/// `withIsolatedSubagentMcpClientCore`.
pub async fn with_isolated_subagent_mcp_client_core<T, F, Fut>(
    server: &McpServer,
    signal: &CancellationToken,
    configuration_lease: Arc<dyn SubagentMcpConfigurationLease>,
    deps: Arc<dyn IsolatedSubagentMcpClientDependencies>,
    operation: F,
) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(Arc<dyn SubagentMcpClientPort>) -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, String>> + Send + 'static,
{
    if let Some(reason) = signal.abort_reason() {
        return Err(reason);
    }
    if server.auth_provider.is_some() {
        return Err("Provider-authenticated MCP is unavailable to child agents.".to_owned());
    }
    if server.transport == McpTransport::Stdio {
        return Err("Subagent MCP requires an isolated remote transport.".to_owned());
    }
    configuration_lease.assert_current()?;

    let sig_c = signal.clone();
    let active: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || !sig_c.is_cancelled());
    let server_c = server.clone();
    let sig_op = signal.clone();
    let deps_op = Arc::clone(&deps);
    let lease_op = Arc::clone(&configuration_lease);
    let active_op = Arc::clone(&active);

    let boxed = deps
        .with_configured(
            server,
            active,
            Box::pin(async move {
                let client = deps_op.create_client();
                let client_abort = Arc::clone(&client);
                let abort_tok = sig_op.clone();
                let abort_guard = tokio::spawn(async move {
                    abort_tok.cancelled().await;
                    close_bounded(client_abort.as_ref()).await;
                });

                let run_res: Result<Box<dyn std::any::Any + Send>, String> = async {
                    let cred_before = deps_op.resolve_credential_boundary(&server_c, &sig_op).await?;
                    let redactors = Arc::new(Mutex::new(vec![cred_before.redactor()]));
                    let redactors_reg = Arc::clone(&redactors);
                    let register_redactor: RegisterRedactorFn = Arc::new(move |r| {
                        let mut guard = redactors_reg.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if guard.len() >= MAX_SUBAGENT_MCP_CLIENT_REDACTORS {
                            return Err("MCP credential redaction limit exceeded.".to_owned());
                        }
                        guard.push(r);
                        Ok(())
                    });
                    let authenticated = deps_op.resolve_auth(&server_c, Arc::clone(&active_op)).await?;
                    let transport = deps_op.make_transport(
                        &authenticated,
                        Arc::clone(&active_op),
                        MakeTransportOptions {
                            force_no_redirect: true,
                            register_credential_redactor: Arc::clone(&register_redactor),
                        },
                    )?;
                    assert_raw_request_current(lease_op.as_ref(), &sig_op)?;
                    client
                        .connect(
                            transport,
                            IsolatedMcpRequestOptions {
                                signal: sig_op.clone(),
                                timeout_ms: SUBAGENT_MCP_REQUEST_TIMEOUT_MS,
                            },
                        )
                        .await?;
                    if let Some(reason) = sig_op.abort_reason() {
                        return Err(reason);
                    }
                    let cred_after = deps_op.resolve_credential_boundary(&server_c, &sig_op).await?;
                    if cred_after.revision != cred_before.revision {
                        return Err("MCP credential revision changed.".to_owned());
                    }
                    register_redactor(cred_after.redactor())?;

                    let port: Arc<dyn SubagentMcpClientPort> = Arc::new(IsolatedClientPort {
                        server: server_c,
                        session_signal: sig_op,
                        lease: lease_op,
                        deps: Arc::clone(&deps_op),
                        client: Arc::clone(&client),
                        credential_revision: cred_after.revision,
                        redactors,
                        call_guard: Arc::new(Mutex::new(None)),
                    });
                    let val = operation(port).await?;
                    let any: Box<dyn std::any::Any + Send> = Box::new(val);
                    Ok(any)
                }
                .await;

                abort_guard.abort();
                close_bounded(client.as_ref()).await;
                run_res
            }),
        )
        .await?;

    boxed.downcast::<T>().map(|b| *b).map_err(|_| "Isolated MCP client result type mismatch.".to_owned())
}
