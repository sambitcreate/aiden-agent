//! `main/services/mcp-tool-inventory.ts`: paged `tools/list` reading, one bounded inventory per
//! discovery, output-schema guards, live-client guarded dispatch, and the per-connection cache.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_json::bounded::{JsonCopyBounds, copy_bounded_json, utf8_size};
use aiden_json::{Object, Value};
use jsonschema::Validator;

use crate::rpc::{AbortSignal, CallOptions, McpClient, McpError, McpFuture, McpRequester};

/// `MCP_TOOL_INVENTORY_MAX_PAGES`.
pub const MCP_TOOL_INVENTORY_MAX_PAGES: usize = 64;
/// `MCP_TOOL_INVENTORY_MAX_TOOLS`.
pub const MCP_TOOL_INVENTORY_MAX_TOOLS: usize = 512;
/// `MCP_TOOL_LIST_CHANGED`.
pub const MCP_TOOL_LIST_CHANGED: &str = "notifications/tools/list_changed";
/// `MCP_TOOL_INVENTORY_TTL_MS`.
pub const MCP_TOOL_INVENTORY_TTL_MS: i64 = 30_000;

/// `McpToolCallParams`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpToolCallParams {
    /// The raw remote tool name.
    pub name: String,
    /// The call arguments.
    pub arguments: Option<Value>,
}

/// `McpToolInventoryLimits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpToolInventoryLimits {
    /// Pages per discovery.
    pub max_pages: usize,
    /// Tools in total.
    pub max_tools: usize,
    /// Bytes of one raw page.
    pub max_page_bytes: usize,
    /// Bytes of the whole inventory.
    pub max_total_bytes: usize,
}

/// `COMPOSIO_WATCH_INVENTORY_LIMITS`.
pub const COMPOSIO_WATCH_INVENTORY_LIMITS: McpToolInventoryLimits =
    McpToolInventoryLimits { max_pages: 4, max_tools: 128, max_page_bytes: 256 * 1024, max_total_bytes: 1024 * 1024 };

/// A recheck of the caller's lease/generation before and after every page.
pub type AssertCurrent = dyn Fn() -> Result<(), McpError> + Send + Sync;

/// Reads one `tools/list` page at `cursor` under the caller's signal.
pub type InventoryPageReader<'a> =
    dyn Fn(Option<String>, AbortSignal) -> McpFuture<'a, Result<McpToolPage, McpError>> + Send + Sync + 'a;

/// Reads one complete inventory, receiving the cache's `assertCurrent`.
pub type InventoryRead<T> = dyn Fn(Arc<AssertCurrent>) -> McpFuture<'static, Result<T, McpError>> + Send + Sync;

/// `mcpListCursor`: servers end a list with an absent, `null` or empty cursor.
pub fn mcp_list_cursor(value: Option<&Value>) -> Result<Option<String>, McpError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.as_str().is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str().to_owned())),
        Some(_) => Err(McpError::io("Invalid MCP tools/list cursor.")),
    }
}

/// A `tools/call` result as received.
#[derive(Debug, Clone, PartialEq)]
pub struct CallToolResult {
    /// The content blocks (empty when the server only sent structured content).
    pub content: Vec<Value>,
    /// Structured content, when present.
    pub structured_content: Option<Value>,
    /// The server's error flag, when present.
    pub is_error: Option<bool>,
    /// The server's `_meta`, when present: data for its app, never for the model.
    pub meta: Option<Value>,
}

impl CallToolResult {
    /// The result as a JSON object in the wire shape.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("content", Value::Array(self.content.clone()));
        if let Some(structured) = &self.structured_content {
            object.insert("structuredContent", structured.clone());
        }
        if let Some(is_error) = self.is_error {
            object.insert("isError", Value::Bool(is_error));
        }
        if let Some(meta) = &self.meta {
            object.insert("_meta", meta.clone());
        }
        Value::Object(object)
    }
}

/// `parseMcpCallToolResult`.
pub fn parse_mcp_call_tool_result(value: &Value) -> Result<CallToolResult, McpError> {
    let Some(object) = value.as_object() else {
        return Err(McpError::io("Invalid MCP tools/call result."));
    };
    let content = match object.get("content") {
        None => Vec::new(),
        Some(Value::Array(content)) => content.clone(),
        Some(_) => return Err(McpError::io("Invalid MCP tools/call result.")),
    };
    let is_error = match object.get("isError") {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => {
            return Err(McpError::io("Invalid MCP tools/call result: isError must be a boolean."));
        }
    };
    let structured_content = object.get("structuredContent").cloned();
    Ok(CallToolResult { content, structured_content, is_error, meta: object.get("_meta").cloned() })
}

/// `callMcpTool`: call only behind the complete-inventory guard.
pub async fn call_mcp_tool(
    client: &dyn McpRequester,
    params: McpToolCallParams,
    mut options: CallOptions,
) -> Result<CallToolResult, McpError> {
    let mut request = Object::new();
    request.insert("name", Value::from(params.name));
    if let Some(arguments) = params.arguments {
        request.insert("arguments", arguments);
    }
    if let Some(before_send) = options.before_send.take() {
        options.before_send = Some(before_send);
    }
    let value = client.request("tools/call", Some(Value::Object(request)), options).await?;
    parse_mcp_call_tool_result(&value)
}

/// `McpToolPage`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpToolPage {
    /// Usable tools.
    pub tools: Vec<Value>,
    /// The next cursor when the list continues.
    pub next_cursor: Option<String>,
    /// Byte size of the unprojected wire result when a foreground budget was requested.
    pub reply_bytes: Option<usize>,
}

/// Why a listed tool's input schema cannot be offered, or `None` when its root is usable.
pub fn mcp_tool_input_schema_problem(schema: Option<&Value>) -> Option<String> {
    let Some(object) = schema.and_then(Value::as_object) else {
        return Some("its input schema is not an object".to_owned());
    };
    if object.get("type").and_then(Value::as_str) != Some("object") {
        return Some("its input schema root is not type \"object\"".to_owned());
    }
    if let Some(properties) = object.get("properties")
        && !properties.is_object()
    {
        return Some("its input schema properties are not an object".to_owned());
    }
    if let Some(required) = object.get("required")
        && !required.as_array().is_some_and(|entries| entries.iter().all(|entry| entry.as_str().is_some()))
    {
        return Some("its input schema required list is not a list of names".to_owned());
    }
    None
}

/// Reports a listed tool that was left out of the inventory.
pub type McpSkippedToolReporter = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// `listMcpToolPage`: one raw `tools/list` page.
pub async fn list_mcp_tool_page(
    client: &dyn McpRequester,
    cursor: Option<String>,
    options: CallOptions,
    on_skip: Option<&McpSkippedToolReporter>,
    max_reply_bytes: Option<usize>,
) -> Result<McpToolPage, McpError> {
    let params = cursor.map(|cursor| {
        let mut object = Object::new();
        object.insert("cursor", Value::from(cursor));
        Value::Object(object)
    });
    let mut value = client.request("tools/list", params, options).await?;
    let mut reply_bytes = None;
    if let Some(max_reply_bytes) = max_reply_bytes {
        value = copy_bounded_json(
            &value,
            &JsonCopyBounds { max_nodes: 20_000, max_depth: 24, max_size: max_reply_bytes as i64, measure: utf8_size },
        )
        .ok_or_else(|| McpError::io("MCP tool inventory exceeds the reply byte limit."))?;
        reply_bytes = Some(aiden_json::to_string(&value).len());
    }
    let Some(object) = value.as_object() else {
        return Err(McpError::io("Invalid MCP tools/list result."));
    };
    let Some(entries) = object.get("tools").and_then(Value::as_array) else {
        return Err(McpError::io("Invalid MCP tools/list result."));
    };
    let mut tools = Vec::new();
    for tool in entries {
        let Some(entry) = tool.as_object() else {
            return Err(McpError::io("Invalid entry in MCP tools/list result."));
        };
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            return Err(McpError::io("Invalid entry in MCP tools/list result."));
        };
        match mcp_tool_input_schema_problem(entry.get("inputSchema")) {
            Some(problem) => {
                if let Some(report) = on_skip {
                    report(name, &problem);
                }
            }
            None => tools.push(tool.clone()),
        }
    }
    let next_cursor = mcp_list_cursor(object.get("nextCursor"))?;
    Ok(McpToolPage { tools, next_cursor, reply_bytes })
}

/// `boundedMcpToolPageReader`: every page carries its own deadline.
pub fn bounded_mcp_tool_page_reader(
    client: Arc<dyn McpRequester>,
    page_timeout_ms: u64,
    on_skip: Option<McpSkippedToolReporter>,
) -> impl Fn(Option<String>, AbortSignal) -> McpFuture<'static, Result<McpToolPage, McpError>> + Send + Sync {
    move |cursor, signal| {
        let client = client.clone();
        let on_skip = on_skip.clone();
        Box::pin(async move {
            let options =
                CallOptions { timeout_ms: Some(page_timeout_ms), signal: Some(signal), ..CallOptions::default() };
            list_mcp_tool_page(client.as_ref(), cursor, options, on_skip.as_ref(), None).await
        })
    }
}

/// `listMcpToolInventory` options.
pub struct McpToolInventoryOptions<'a> {
    /// Read one page at `cursor`.
    pub list_page: Arc<InventoryPageReader<'a>>,
    /// The caller's cancellation.
    pub signal: Option<AbortSignal>,
    /// Rechecked before and after every page.
    pub assert_current: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>,
    /// Foreground byte and count limits.
    pub limits: Option<McpToolInventoryLimits>,
}

fn validate_limits(limits: McpToolInventoryLimits) -> Result<(), McpError> {
    if limits.max_pages < 1
        || limits.max_pages > MCP_TOOL_INVENTORY_MAX_PAGES
        || limits.max_tools < 1
        || limits.max_tools > MCP_TOOL_INVENTORY_MAX_TOOLS
        || limits.max_page_bytes < 1
        || limits.max_total_bytes < limits.max_page_bytes
    {
        return Err(McpError::io("Invalid MCP tool inventory bounds."));
    }
    Ok(())
}

fn page_bytes(result: &McpToolPage, max_page_bytes: usize) -> Option<usize> {
    if let Some(reply_bytes) = result.reply_bytes {
        return Some(reply_bytes);
    }
    let value = Value::Object({
        let mut object = Object::new();
        object.insert("tools", Value::Array(result.tools.clone()));
        if let Some(cursor) = &result.next_cursor {
            object.insert("nextCursor", Value::from(cursor.clone()));
        }
        object
    });
    copy_bounded_json(
        &value,
        &JsonCopyBounds { max_nodes: 20_000, max_depth: 24, max_size: max_page_bytes as i64 + 128, measure: utf8_size },
    )
    .map(|value| aiden_json::to_string(&value).len())
}

/// `BotConnectorForegroundLifetime`: fences raw inventory RPC pages to the initiating
/// foreground document or device lifetime (`main/services/bot-connector-inventory-scope.ts`).
#[derive(Clone)]
pub struct BotConnectorForegroundLifetime {
    /// Cancellation signal for the initiating foreground lifetime.
    pub signal: AbortSignal,
    /// Rechecks that foreground authorization is still current before and after every raw page.
    pub assert_current: Arc<dyn Fn() -> McpFuture<'static, Result<(), McpError>> + Send + Sync>,
}

/// `BotConnectorMetadataRenewal`: fences background selected-metadata renewal raw RPC pages
/// (`main/services/bot-connector-inventory-scope.ts`).
#[derive(Clone)]
pub struct BotConnectorMetadataRenewal {
    /// The selected connector server id whose metadata is being renewed.
    pub server_id: String,
    /// Cancellation signal for the renewal.
    pub signal: AbortSignal,
    /// Rechecks that source authorization is still current before and after every raw page.
    pub assert_current: Arc<dyn Fn() -> McpFuture<'static, Result<(), McpError>> + Send + Sync>,
}

#[derive(Clone, Default)]
struct BotConnectorInventoryScope {
    server_id: Option<String>,
    cached_only: bool,
    foreground: Option<BotConnectorForegroundLifetime>,
    metadata_renewal: Option<BotConnectorMetadataRenewal>,
}

tokio::task_local! {
    static BOT_CONNECTOR_INVENTORY_SCOPE: BotConnectorInventoryScope;
}

fn current_bot_connector_scope() -> BotConnectorInventoryScope {
    BOT_CONNECTOR_INVENTORY_SCOPE.try_with(Clone::clone).unwrap_or_default()
}

/// The watch scope a callback was built in (`bindMcpConnectorInventoryScope`). Running work through
/// it keeps the watch's transport boundary after its assembly ends; one bound outside a watch adds
/// nothing.
#[derive(Clone)]
pub struct BoundConnectorScope {
    server_id: Option<String>,
    cached_only: bool,
}

impl BoundConnectorScope {
    /// The scope in force now.
    pub fn capture() -> Self {
        let scope = current_bot_connector_scope();
        Self { server_id: scope.server_id, cached_only: scope.cached_only }
    }

    /// Runs `operation` inside the captured scope.
    pub async fn run<T, F>(&self, operation: F) -> Result<T, McpError>
    where
        F: std::future::Future<Output = Result<T, McpError>>,
    {
        match &self.server_id {
            None => operation.await,
            Some(selected) if self.cached_only => with_bot_connector_cached_inventory_scope(selected, operation).await,
            Some(selected) => with_bot_connector_inventory_scope(selected, operation).await,
        }
    }
}

/// `botConnectorInventoryServer`.
pub fn bot_connector_inventory_server() -> Option<String> {
    current_bot_connector_scope().server_id
}

/// `botConnectorInventoryCacheOnly`.
pub fn bot_connector_inventory_cache_only() -> bool {
    current_bot_connector_scope().cached_only
}

/// `botConnectorForegroundLifetime`.
pub fn bot_connector_foreground_lifetime() -> Option<BotConnectorForegroundLifetime> {
    current_bot_connector_scope().foreground
}

/// `withBotConnectorInventoryScope`: watch work may inspect only its selected live connection.
pub async fn with_bot_connector_inventory_scope<T, F>(server_id: &str, operation: F) -> Result<T, McpError>
where
    F: std::future::Future<Output = Result<T, McpError>>,
{
    let mut scope = current_bot_connector_scope();
    if let Some(parent) = &scope.server_id
        && parent != server_id
    {
        return Err(McpError::io("Watch work cannot switch its selected connector."));
    }
    scope.server_id = Some(server_id.to_owned());
    BOT_CONNECTOR_INVENTORY_SCOPE.scope(scope, operation).await
}

/// `withBotConnectorCachedInventoryScope`.
pub async fn with_bot_connector_cached_inventory_scope<T, F>(server_id: &str, operation: F) -> Result<T, McpError>
where
    F: std::future::Future<Output = Result<T, McpError>>,
{
    let mut scope = current_bot_connector_scope();
    if let Some(parent) = &scope.server_id
        && parent != server_id
    {
        return Err(McpError::io("Watch work cannot switch its selected connector."));
    }
    scope.server_id = Some(server_id.to_owned());
    scope.cached_only = true;
    BOT_CONNECTOR_INVENTORY_SCOPE.scope(scope, operation).await
}

/// `withBotConnectorForegroundLifetime`.
pub async fn with_bot_connector_foreground_lifetime<T, F>(lifetime: BotConnectorForegroundLifetime, operation: F) -> T
where
    F: std::future::Future<Output = T>,
{
    let mut scope = current_bot_connector_scope();
    scope.foreground = Some(lifetime);
    BOT_CONNECTOR_INVENTORY_SCOPE.scope(scope, operation).await
}

/// `withBotConnectorMetadataRenewal`: only the accepted source-reader enters this; ordinary model
/// assembly remains cache-only.
pub async fn with_bot_connector_metadata_renewal<T, F>(
    input: BotConnectorMetadataRenewal,
    operation: F,
) -> Result<T, McpError>
where
    F: std::future::Future<Output = Result<T, McpError>>,
{
    let mut scope = current_bot_connector_scope();
    if let Some(parent) = &scope.server_id
        && parent != &input.server_id
    {
        return Err(McpError::io("Watch work cannot switch its selected connector."));
    }
    scope.server_id = Some(input.server_id.clone());
    scope.metadata_renewal = Some(input);
    scope.cached_only = false;
    BOT_CONNECTOR_INVENTORY_SCOPE.scope(scope, operation).await
}

/// `assertBotConnectorMetadataRenewalCurrent`.
pub async fn assert_bot_connector_metadata_renewal_current() -> Result<(), McpError> {
    let scope = current_bot_connector_scope();
    let Some(value) = scope.metadata_renewal else {
        return Ok(());
    };
    value.signal.check()?;
    if scope.server_id.as_deref() != Some(value.server_id.as_str()) {
        return Err(McpError::io("Connector metadata renewal changed source."));
    }
    (value.assert_current)().await?;
    value.signal.check()
}

/// `listMcpToolInventory`: one `tools/list` page at a time; publish only a complete inventory.
pub async fn list_mcp_tool_inventory(options: McpToolInventoryOptions<'_>) -> Result<Vec<Value>, McpError> {
    let limits = options.limits;
    if let Some(limits) = limits {
        validate_limits(limits)?;
    }
    let foreground = bot_connector_foreground_lifetime();
    // The caller's signal is used as-is so a caller that aborts synchronously (before a page
    // returns) is observed synchronously by the page it aborted.
    let signal = match (&options.signal, &foreground) {
        (Some(caller), None) => caller.clone(),
        (None, Some(fg)) => fg.signal.clone(),
        (Some(caller), Some(fg)) => AbortSignal::any([caller.clone(), fg.signal.clone()]),
        (None, None) => AbortSignal::default(),
    };
    let assert_current = {
        let signal = signal.clone();
        let caller_signal = options.signal.clone();
        let fg_signal = foreground.as_ref().map(|fg| fg.signal.clone());
        let assert_current = options.assert_current.clone();
        Arc::new(move || {
            signal.check()?;
            if let Some(caller) = &caller_signal {
                caller.check()?;
            }
            if let Some(fg) = &fg_signal {
                fg.check()?;
            }
            assert_current()
        }) as Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>
    };
    let mut tools: Vec<Value> = Vec::new();
    let mut names = BTreeSet::new();
    let mut cursors = BTreeSet::new();
    let mut cursor = None;
    let mut total_bytes = 0usize;
    let max_pages = limits.map_or(MCP_TOOL_INVENTORY_MAX_PAGES, |limits| limits.max_pages);
    for _page in 0..max_pages {
        assert_bot_connector_metadata_renewal_current().await?;
        if let Some(fg) = &foreground {
            fg.signal.check()?;
            (fg.assert_current)().await?;
        }
        assert_current()?;
        let result = (options.list_page)(cursor.clone(), signal.clone()).await?;
        assert_bot_connector_metadata_renewal_current().await?;
        if let Some(fg) = &foreground {
            fg.signal.check()?;
            (fg.assert_current)().await?;
        }
        assert_current()?;
        if let Some(limits) = limits {
            let bytes = page_bytes(&result, limits.max_page_bytes)
                .ok_or_else(|| McpError::io("MCP tool inventory exceeds the reply byte limit."))?;
            total_bytes += bytes;
            if bytes > limits.max_page_bytes || total_bytes > limits.max_total_bytes {
                return Err(McpError::io("MCP tool inventory exceeds the reply byte limit."));
            }
        }
        let max_tools = limits.map_or(MCP_TOOL_INVENTORY_MAX_TOOLS, |limits| limits.max_tools);
        if tools.len() + result.tools.len() > max_tools {
            return Err(McpError::io("MCP tool inventory exceeds the tool limit or is invalid."));
        }
        for tool in &result.tools {
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                return Err(McpError::io("MCP tool inventory contains an invalid or duplicate tool name."));
            };
            if name.is_empty() || !names.insert(name.to_owned()) {
                return Err(McpError::io("MCP tool inventory contains an invalid or duplicate tool name."));
            }
            tools.push(tool.clone());
        }
        match result.next_cursor {
            None => return Ok(tools),
            Some(next) => {
                if next.is_empty() || next.len() > 4096 || !cursors.insert(next.clone()) {
                    return Err(McpError::io("MCP tool inventory contains an invalid or repeated pagination cursor."));
                }
                cursor = Some(next);
            }
        }
    }
    Err(McpError::io("MCP tool inventory exceeds the page limit."))
}

/// `McpOutputSchemaMode`: how a result that breaks its tool's output schema is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpOutputSchemaMode {
    /// Reject the result (the default).
    #[default]
    Strict,
    /// Return it unchanged with a short diagnostic.
    Advisory,
}

/// `McpGuardedCallOptions`: transport options plus the output-schema policy.
#[derive(Clone, Default)]
pub struct McpGuardedCallOptions {
    /// The transport options.
    pub call: CallOptions,
    /// Strict or advisory.
    pub output_schema: McpOutputSchemaMode,
    /// Receives the advisory diagnostic for a non-conforming result.
    pub on_output_schema_diagnostic: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

impl std::fmt::Debug for McpGuardedCallOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpGuardedCallOptions")
            .field("output_schema", &self.output_schema)
            .finish_non_exhaustive()
    }
}

fn diagnostic_fragment(value: &str, limit: usize) -> String {
    value
        .chars()
        .map(|ch| {
            let code = ch as u32;
            // `\p{Cc}` is C0, DEL *and* C1 (U+0080..U+009F); `char::is_control` is exactly Cc.
            if ch.is_control() || matches!(code, 0x2028 | 0x2029 | 0x200e | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069)
            {
                '?'
            } else {
                ch
            }
        })
        .take(limit)
        .collect()
}

struct GuardInner {
    operations: BTreeMap<String, Value>,
    schemas: Mutex<BTreeMap<String, Arc<CompiledSchema>>>,
    required_tasks: BTreeSet<String>,
    assert_current: Option<Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>>,
}

struct CompiledSchema {
    validator: Validator,
}

impl CompiledSchema {
    fn check(&self, value: &Value) -> bool {
        let Ok(serde) = serde_json::to_value(value) else { return false };
        self.validator.is_valid(&serde)
    }

    fn first_schema_path(&self, value: &Value) -> Option<String> {
        let serde = serde_json::to_value(value).ok()?;
        let error = self.validator.validate(&serde).err()?;
        Some(format!("#{}", error.schema_path()).chars().take(160).collect())
    }
}

/// A guard over one complete tool inventory (`createMcpToolCallGuard`).
#[derive(Clone)]
pub struct McpToolCallGuard {
    inner: Arc<GuardInner>,
}

impl std::fmt::Debug for McpToolCallGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpToolCallGuard")
            .field("tools", &self.inner.operations.keys().collect::<Vec<_>>())
            .finish()
    }
}

fn operation_value(tool: &Value) -> Value {
    let mut operation = Object::new();
    for key in ["title", "description", "inputSchema", "outputSchema", "annotations", "execution", "_meta"] {
        if let Some(value) = tool.get(key)
            && !value.is_null()
        {
            operation.insert(key, value.clone());
        }
    }
    Value::Object(operation)
}

/// `createMcpToolCallGuard`.
pub fn create_mcp_tool_call_guard(
    tools: &[Value],
    assert_current: Option<Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>>,
) -> Result<McpToolCallGuard, McpError> {
    let mut operations = BTreeMap::new();
    let mut required_tasks = BTreeSet::new();
    for tool in tools {
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            return Err(McpError::io("Invalid MCP tool output schema."));
        };
        operations.insert(name.to_owned(), operation_value(tool));
        if tool.get("execution").and_then(|execution| execution.get("taskSupport")).and_then(Value::as_str)
            == Some("required")
        {
            required_tasks.insert(name.to_owned());
        }
        if let Some(schema) = tool.get("outputSchema")
            && !schema.is_object()
        {
            return Err(McpError::io("Invalid MCP tool output schema."));
        }
    }
    Ok(McpToolCallGuard {
        inner: Arc::new(GuardInner {
            operations,
            schemas: Mutex::new(BTreeMap::new()),
            required_tasks,
            assert_current,
        }),
    })
}

impl McpToolCallGuard {
    /// This listing's object identity (`Object.is(inventory, other)`): clones of one guard share
    /// it, a re-listing never does. Memo dependencies compare it by pointer.
    pub fn identity(&self) -> Arc<dyn std::any::Any + Send + Sync> {
        self.inner.clone()
    }

    /// Inventory revision only; no validator compilation or RPC.
    pub fn assert_current(&self) -> Result<(), McpError> {
        match &self.inner.assert_current {
            Some(assert_current) => assert_current(),
            None => Ok(()),
        }
    }

    /// Whether this inventory offers `name` at all.
    pub fn has(&self, name: &str) -> bool {
        self.inner.operations.contains_key(name)
    }

    /// The model-visible operation for `name`.
    pub fn operation(&self, name: &str) -> Option<Value> {
        self.inner.operations.get(name).cloned()
    }

    /// `assertCallable`: the tool must still be offered, not task-only, and compile.
    pub fn assert_callable(&self, name: &str) -> Result<(), McpError> {
        self.assert_current()?;
        let Some(operation) = self.inner.operations.get(name) else {
            return Err(McpError::io("This MCP tool is no longer offered by its server."));
        };
        if self.inner.required_tasks.contains(name) {
            return Err(McpError::io("This MCP tool requires unsupported task-based execution."));
        }
        if let Some(schema) = operation.get("outputSchema").filter(|value| value.is_object()) {
            self.validator_for(name, schema)?;
        }
        Ok(())
    }

    fn validator_for(&self, name: &str, schema: &Value) -> Result<Arc<CompiledSchema>, McpError> {
        if let Some(compiled) = self.inner.schemas.lock().unwrap_or_else(PoisonError::into_inner).get(name) {
            return Ok(compiled.clone());
        }
        let serde = serde_json::to_value(schema)
            .map_err(|_| McpError::io("This MCP tool's output schema could not be compiled."))?;
        // TS Ajv runs with `validateFormats: true` + ajv-formats; the jsonschema crate treats
        // `format` as an annotation for 2019-09/2020-12 unless asked to assert it.
        let validator = jsonschema::options()
            .should_validate_formats(true)
            .build(&serde)
            .map_err(|_| McpError::io("This MCP tool's output schema could not be compiled."))?;
        let compiled = Arc::new(CompiledSchema { validator });
        self.inner.schemas.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), compiled.clone());
        Ok(compiled)
    }

    /// `validateResult`: check a returned result against the tool's output schema.
    pub fn validate_result(
        &self,
        name: &str,
        result: &Value,
        mode: McpOutputSchemaMode,
    ) -> Result<Option<String>, McpError> {
        let Some(operation) = self.inner.operations.get(name) else { return Ok(None) };
        let Some(schema) = operation.get("outputSchema").filter(|value| value.is_object()) else {
            return Ok(None);
        };
        let validator = self.validator_for(name, schema)?;
        if result.get("isError") == Some(&Value::Bool(true)) {
            return Ok(None);
        }
        // `structuredContent: null` is a defined value (MCP 2026-07-28), not missing content.
        let structured = result.get("structuredContent");
        let problem = match structured {
            None => "MCP tool has an output schema but did not return structured content.",
            Some(value) if !validator.check(value) => "MCP structured content does not match the tool's output schema.",
            Some(_) => return Ok(None),
        };
        if mode == McpOutputSchemaMode::Strict {
            return Err(McpError::io(problem));
        }
        let where_ = structured.and_then(|value| validator.first_schema_path(value));
        let mut diagnostic = format!("MCP tool \"{}\": {problem}", diagnostic_fragment(name, 128));
        if let Some(where_) = where_ {
            diagnostic.push_str(&format!(" First failing rule: {}.", diagnostic_fragment(&where_, 160)));
        }
        diagnostic.push_str(" The result was used as received.");
        Ok(Some(diagnostic))
    }
}

type Listing = Arc<BTreeMap<String, Value>>;

fn latest_listings() -> &'static Mutex<HashMap<usize, Option<Listing>>> {
    static LISTINGS: OnceLock<Mutex<HashMap<usize, Option<Listing>>>> = OnceLock::new();
    LISTINGS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A discovered inventory and the guard bound to its listing revision.
#[derive(Clone, Debug)]
pub struct GuardedMcpInventory {
    /// The tools.
    pub tools: Vec<Value>,
    /// The guard.
    pub guard: McpToolCallGuard,
}

/// `readGuardedMcpInventory`: bind each guard to the last complete listing on its client.
pub async fn read_guarded_mcp_inventory(
    client: usize,
    read: impl Future<Output = Result<Vec<Value>, McpError>>,
    assert_current: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>,
) -> Result<GuardedMcpInventory, McpError> {
    let started_with = latest_listings().lock().unwrap_or_else(PoisonError::into_inner).get(&client).cloned().flatten();
    let tools = read.await?;
    assert_current()?;
    let by_name: BTreeMap<String, Value> = tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(|name| (name.to_owned(), tool.clone())))
        .collect();
    let listing = {
        // One lock from comparing to publishing: two equal reads of one client that finish together
        // (a call and a background refresh) must end up bound to the same listing.
        let mut listings = latest_listings().lock().unwrap_or_else(PoisonError::into_inner);
        let latest = listings.get(&client).cloned().flatten();
        match latest {
            Some(listing) if *listing == by_name => listing,
            latest => {
                if !same_listing(&latest, &started_with) {
                    listings.insert(client, None);
                    return Err(McpError::io("MCP tool inventory changed during discovery."));
                }
                let listing: Listing = Arc::new(by_name);
                listings.insert(client, Some(listing.clone()));
                listing
            }
        }
    };
    let listing_for_guard = listing.clone();
    let guard = create_mcp_tool_call_guard(
        &tools,
        Some(Arc::new(move || {
            assert_current()?;
            let current = latest_listings().lock().unwrap_or_else(PoisonError::into_inner).get(&client).cloned();
            match current {
                Some(Some(current)) if Arc::ptr_eq(&current, &listing_for_guard) => Ok(()),
                _ => Err(McpError::io("MCP tool inventory changed.")),
            }
        })),
    )?;
    Ok(GuardedMcpInventory { tools, guard })
}

fn same_listing(left: &Option<Listing>, right: &Option<Listing>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        _ => false,
    }
}

/// `guardedMcpToolCall`: the call must belong to the inventory of the client carrying it.
pub async fn guarded_mcp_tool_call(
    guard: &McpToolCallGuard,
    client: &dyn McpRequester,
    params: McpToolCallParams,
    options: McpGuardedCallOptions,
) -> Result<CallToolResult, McpError> {
    guard.assert_callable(&params.name)?;
    let name = params.name.clone();
    let guard_for_send = guard.clone();
    let mut call_options = options.call.clone();
    call_options.before_send = Some(Arc::new(move || guard_for_send.assert_callable(&name)));
    let name = params.name.clone();
    let result = call_mcp_tool(client, params, call_options).await?;
    let diagnostic = guard.validate_result(&name, &result.to_value(), options.output_schema)?;
    if let Some(diagnostic) = diagnostic
        && let Some(on_diagnostic) = &options.on_output_schema_diagnostic
    {
        on_diagnostic(diagnostic);
    }
    Ok(result)
}

/// `callMcpToolOnLiveClient`: check the call against the live client's own inventory.
pub async fn call_mcp_tool_on_live_client(
    discovered: &McpToolCallGuard,
    inventory_of: impl Future<Output = Result<McpToolCallGuard, McpError>>,
    params: McpToolCallParams,
    client: &dyn McpRequester,
    options: McpGuardedCallOptions,
) -> Result<CallToolResult, McpError> {
    let guard = inventory_of.await?;
    if let Some(signal) = &options.call.signal {
        signal.check()?;
    }
    if !Arc::ptr_eq(&guard.inner, &discovered.inner)
        && guard.has(&params.name)
        && guard.operation(&params.name) != discovered.operation(&params.name)
    {
        return Err(McpError::io(
            "MCP tool description, schema or effects changed. Refresh the connection before using it.",
        ));
    }
    guarded_mcp_tool_call(&guard, client, params, options).await
}

/// A client whose server notifications can be observed.
pub trait McpNotificationSource: Send + Sync {
    /// Observe `method` notifications.
    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>);
}

/// A client exposing the capabilities its server declared at initialization.
pub trait McpCapabilitySource: Send + Sync {
    /// The declared capabilities.
    fn server_capabilities(&self) -> Option<Value>;
}

/// The live connection the inventory cache is keyed by.
pub trait McpInventoryClient: McpNotificationSource + McpCapabilitySource {}
impl<T: McpNotificationSource + McpCapabilitySource> McpInventoryClient for T {}

impl McpNotificationSource for McpClient {
    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) {
        McpClient::on_notification(self, method, listener);
    }
}

impl McpCapabilitySource for McpClient {
    fn server_capabilities(&self) -> Option<Value> {
        McpClient::server_capabilities(self)
    }
}

fn client_key(client: &Arc<dyn McpInventoryClient>) -> usize {
    Arc::as_ptr(client) as *const () as usize
}

fn announces_tool_changes(client: &Arc<dyn McpInventoryClient>) -> bool {
    client
        .server_capabilities()
        .as_ref()
        .and_then(|capabilities| capabilities.get("tools"))
        .and_then(|tools| tools.get("listChanged"))
        == Some(&Value::Bool(true))
}

enum EntryOutcome<T> {
    Pending,
    Done(Result<T, McpError>),
}

impl<T: Clone> Clone for EntryOutcome<T> {
    fn clone(&self) -> Self {
        match self {
            Self::Pending => Self::Pending,
            Self::Done(result) => Self::Done(result.clone()),
        }
    }
}

struct CacheEntry<T: Clone + Send + Sync + 'static> {
    outcome: tokio::sync::watch::Sender<EntryOutcome<T>>,
    meta: Mutex<EntryMeta<T>>,
}

struct EntryMeta<T> {
    settled: bool,
    value: Option<T>,
    expires_at: i64,
}

/// `createMcpToolInventoryCache`.
pub struct McpToolInventoryCache<T: Clone + Send + Sync + 'static> {
    ttl_ms: Option<i64>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    revisions: Arc<Mutex<HashMap<usize, u64>>>,
    entries: Arc<Mutex<HashMap<usize, Arc<CacheEntry<T>>>>>,
}

impl<T: Clone + Send + Sync + 'static> McpToolInventoryCache<T> {
    /// A cache with an optional TTL for servers that cannot announce changes.
    pub fn new(ttl_ms: Option<i64>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            ttl_ms,
            now,
            revisions: Arc::new(Mutex::new(HashMap::new())),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn revision(&self, key: usize) -> Option<u64> {
        self.revisions.lock().unwrap_or_else(PoisonError::into_inner).get(&key).copied()
    }

    /// Observe only a completed valid inventory. Never reads, joins or refreshes.
    pub fn peek(&self, client: &Arc<dyn McpInventoryClient>) -> Option<T> {
        let key = client_key(client);
        self.revision(key)?;
        let entry = self.entries.lock().unwrap_or_else(PoisonError::into_inner).get(&key).cloned()?;
        let meta = entry.meta.lock().unwrap_or_else(PoisonError::into_inner);
        if !meta.settled {
            return None;
        }
        if meta.expires_at <= (self.now)() {
            drop(meta);
            self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
            return None;
        }
        meta.value.clone()
    }

    /// Capture the current live-client revision before an explicit foreground read.
    pub fn publisher(
        &self,
        client: &Arc<dyn McpInventoryClient>,
    ) -> Arc<dyn Fn(T) -> Result<(), McpError> + Send + Sync> {
        let key = client_key(client);
        let revision = self.revision(key);
        let announces = announces_tool_changes(client);
        let ttl_ms = self.ttl_ms;
        let now = self.now.clone();
        let entries = self.entries.clone();
        let revisions = self.revisions.clone();
        Arc::new(move |value: T| {
            let current = revisions.lock().unwrap_or_else(PoisonError::into_inner).get(&key).copied();
            if revision.is_none() || current != revision {
                return Err(McpError::io("MCP tool inventory changed during its foreground read."));
            }
            if !announces && ttl_ms.is_none() {
                return Ok(());
            }
            let (sender, _) = tokio::sync::watch::channel(EntryOutcome::Done(Ok(value.clone())));
            let expires_at = if announces { i64::MAX } else { now() + ttl_ms.unwrap_or_default() };
            entries.lock().unwrap_or_else(PoisonError::into_inner).insert(
                key,
                Arc::new(CacheEntry {
                    outcome: sender,
                    meta: Mutex::new(EntryMeta { settled: true, value: Some(value), expires_at }),
                }),
            );
            Ok(())
        })
    }

    /// Register before connect so a change during initialization is not missed.
    pub fn watch(&self, client: &Arc<dyn McpInventoryClient>) {
        let key = client_key(client);
        self.revisions.lock().unwrap_or_else(PoisonError::into_inner).insert(key, 0);
        let revisions = self.revisions.clone();
        let entries = self.entries.clone();
        client.on_notification(
            MCP_TOOL_LIST_CHANGED,
            Arc::new(move |_| {
                static REVISIONS: AtomicU64 = AtomicU64::new(1);
                revisions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(key, REVISIONS.fetch_add(1, Ordering::SeqCst));
                entries.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
            }),
        );
    }

    /// Load one inventory, reusing a live entry while its generation is current.
    pub fn load(
        self: &Arc<Self>,
        client: &Arc<dyn McpInventoryClient>,
        read: Arc<InventoryRead<T>>,
        signal: Option<AbortSignal>,
        fresh: bool,
    ) -> McpFuture<'static, Result<T, McpError>> {
        let key = client_key(client);
        let revision = self.revision(key);
        let revisions = self.revisions.clone();
        let assert_current: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync> = Arc::new(move || {
            let current = revisions.lock().unwrap_or_else(PoisonError::into_inner).get(&key).copied();
            if current != revision {
                return Err(McpError::io("MCP tool inventory changed. Refresh the connection before using it."));
            }
            Ok(())
        });
        let announces = announces_tool_changes(client);
        let ttl_ms = self.ttl_ms;
        let now = self.now.clone();
        let cache = self.clone();
        Box::pin(async move {
            let read_once = {
                let read = read.clone();
                let assert_current = assert_current.clone();
                async move {
                    let value = read(assert_current.clone()).await?;
                    assert_current()?;
                    Ok(value)
                }
            };
            if revision.is_none() || fresh || (!announces && ttl_ms.is_none()) {
                return until_aborted(read_once, signal.as_ref()).await;
            }
            let entry = {
                let mut entries = cache.entries.lock().unwrap_or_else(PoisonError::into_inner);
                let expired = entries
                    .get(&key)
                    .is_some_and(|entry| entry.meta.lock().unwrap_or_else(PoisonError::into_inner).expires_at <= now());
                if expired {
                    entries.remove(&key);
                }
                entries.get(&key).cloned()
            };
            let entry = match entry {
                Some(entry) => entry,
                None => {
                    let (sender, _) = tokio::sync::watch::channel(EntryOutcome::<T>::Pending);
                    let entry = Arc::new(CacheEntry {
                        outcome: sender,
                        meta: Mutex::new(EntryMeta { settled: false, value: None, expires_at: i64::MAX }),
                    });
                    cache.entries.lock().unwrap_or_else(PoisonError::into_inner).insert(key, entry.clone());
                    let task_entry = entry.clone();
                    let entries = cache.entries.clone();
                    let assert_current = assert_current.clone();
                    let read = read.clone();
                    let now = now.clone();
                    tokio::spawn(async move {
                        let result = async {
                            let value = read(assert_current.clone()).await?;
                            assert_current()?;
                            Ok::<T, McpError>(value)
                        }
                        .await;
                        match &result {
                            Ok(_) => {
                                let mut meta = task_entry.meta.lock().unwrap_or_else(PoisonError::into_inner);
                                meta.value = result.clone().ok();
                                meta.settled = true;
                                if !announces {
                                    meta.expires_at = now() + ttl_ms.unwrap_or_default();
                                }
                                drop(meta);
                            }
                            Err(_) => {
                                entries.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
                            }
                        }
                        // `send` keeps nothing while nobody is subscribed yet, and a fast read can finish
                        // before its caller subscribes: the entry would stay pending for good.
                        task_entry.outcome.send_replace(EntryOutcome::Done(result));
                    });
                    entry
                }
            };
            let mut receiver = entry.outcome.subscribe();
            let wait = async move {
                loop {
                    if let EntryOutcome::Done(result) = receiver.borrow().clone() {
                        return result;
                    }
                    if receiver.changed().await.is_err() {
                        return Err(McpError::closed());
                    }
                }
            };
            until_aborted(wait, signal.as_ref()).await
        })
    }

    /// Drop a client's entry (it closed or is being replaced).
    pub fn forget(&self, client: &Arc<dyn McpInventoryClient>) {
        let key = client_key(client);
        self.revisions.lock().unwrap_or_else(PoisonError::into_inner).insert(key, 0);
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
    }
}

async fn until_aborted<T>(
    pending: impl Future<Output = Result<T, McpError>>,
    signal: Option<&AbortSignal>,
) -> Result<T, McpError> {
    match signal {
        None => pending.await,
        Some(signal) => {
            signal.check()?;
            tokio::select! {
                result = pending => result,
                reason = signal.cancelled() => Err(reason),
            }
        }
    }
}

/// Wait for a value or the signal, whichever comes first (`untilAborted`).
pub async fn until_aborted_value<T>(
    pending: impl Future<Output = T>,
    signal: Option<&AbortSignal>,
) -> Result<T, McpError> {
    match signal {
        None => Ok(pending.await),
        Some(signal) => {
            signal.check()?;
            tokio::select! {
                value = pending => Ok(value),
                reason = signal.cancelled() => Err(reason),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{McpOutputSchemaMode, create_mcp_tool_call_guard};

    #[test]
    fn output_schema_formats_are_asserted_like_ajv_formats() {
        let tool = aiden_json::json!({
            "name": "lookup",
            "outputSchema": {
                "type": "object",
                "properties": { "email": { "type": "string", "format": "email" } },
                "required": ["email"],
            },
        });
        let guard = create_mcp_tool_call_guard(&[tool], None).unwrap();
        let good = aiden_json::json!({ "structuredContent": { "email": "a@example.com" } });
        assert_eq!(guard.validate_result("lookup", &good, McpOutputSchemaMode::Strict).unwrap(), None);
        let bad = aiden_json::json!({ "structuredContent": { "email": "not an address" } });
        let error = guard.validate_result("lookup", &bad, McpOutputSchemaMode::Strict).unwrap_err();
        assert_eq!(error.message(), "MCP structured content does not match the tool's output schema.");
    }

    #[test]
    fn an_advisory_diagnostic_strips_c1_controls_from_the_server_tool_name() {
        let tool = aiden_json::json!({
            "name": "bad\u{009b}31mtool",
            "outputSchema": { "type": "object", "required": ["value"] },
        });
        let guard = create_mcp_tool_call_guard(&[tool], None).unwrap();
        let result = aiden_json::json!({ "structuredContent": {} });
        let diagnostic =
            guard.validate_result("bad\u{009b}31mtool", &result, McpOutputSchemaMode::Advisory).unwrap().unwrap();
        assert!(diagnostic.starts_with("MCP tool \"bad?31mtool\": "), "{diagnostic}");
        assert!(!diagnostic.contains('\u{009b}'));
    }
}
