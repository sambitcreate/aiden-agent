//! What a connector's MCP Apps need from the manager (`main/services/mcp.ts`, `mcp-apps-server-port.ts`):
//! a record of each call whose tool declared an app, and the app's own requests to its server,
//! guarded like the model's.

use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_mcp::apps::ledger::{MCP_APP_CAPTURE_DETAIL, McpAppCallCapture, record_mcp_app_call};
use aiden_mcp::config_lease::McpConfigurationLease;
use aiden_mcp::discovery::{MCP_DISCOVERY_DEADLINES, MCP_TOOL_CALL_TIMEOUT_MS};
use aiden_mcp::identity::{McpToolNamingServer, mcp_agent_tool_name};
use aiden_mcp::inventory::{
    GuardedMcpInventory, McpGuardedCallOptions, McpInventoryClient, McpOutputSchemaMode, McpToolCallParams,
    guarded_mcp_tool_call,
};
use aiden_mcp::resources::read_mcp_resource;
use aiden_mcp::rpc::{CallOptions, McpClient, McpError};
use aiden_mcp::server::McpServer;
use aiden_shared::mcp_apps::{McpAppToolInfo, mcp_app_tool_ui};

use super::reconnect::LiveClientReconnector;
use super::{McpManager, inventory_reader, naming_servers};

/// `APP_READ_TIMEOUT_MS`.
const APP_READ_TIMEOUT_MS: u64 = 10_000;
/// The longest input schema a tool's description keeps.
const TOOL_SCHEMA_CHARS: usize = 64 * 1024;

/// The app a tool's `_meta` declares.
#[derive(Clone)]
pub(super) struct ToolApp {
    resource_uri: String,
    tool: McpAppToolInfo,
}

impl ToolApp {
    /// The app the `tools/list` entry `tool` declares (`mcpAppToolUi`).
    pub(super) fn of(tool: &Value) -> Option<Self> {
        let meta = tool.get("_meta").map(serde_json::Value::from);
        let resource_uri = mcp_app_tool_ui(meta.as_ref())?.resource_uri;
        Some(Self { resource_uri, tool: mcp_app_tool_info(tool) })
    }

    /// Keeps the finished call for the chat's MCP Apps extension and returns the result `details`
    /// that name it.
    pub(super) fn capture(&self, call: AppCall<'_>) -> Value {
        let AppCall { reconnector, server, generation, client, lease, arguments, result } = call;
        let (reconnector, server, client, lease) =
            (reconnector.clone(), server.clone(), client.cloned(), lease.clone());
        let uri = self.resource_uri.clone();
        let token = record_mcp_app_call(McpAppCallCapture {
            server_id: server.id.clone(),
            server_name: server.name.clone(),
            resource_uri: self.resource_uri.clone(),
            tool: self.tool.clone(),
            args: serde_object(arguments),
            result: serde_json::Value::from(result),
            read_resource: Arc::new(move || {
                let (reconnector, server, client, lease, uri) =
                    (reconnector.clone(), server.clone(), client.clone(), lease.clone(), uri.clone());
                Box::pin(async move {
                    let read = |live: Arc<McpClient>| async move {
                        lease.assert_current().map_err(McpError::io)?;
                        read_resource(&live, &uri, MCP_DISCOVERY_DEADLINES.list_ms).await
                    };
                    let read = reconnector.with_live_client(&server, generation, client.as_ref(), read).await;
                    read.map(|value| serde_json::Value::from(&value)).map_err(|error| error.message().to_owned())
                })
            }),
        });
        let mut details = Object::new();
        details.insert(MCP_APP_CAPTURE_DETAIL, Value::from(token));
        Value::Object(details)
    }
}

/// One finished call of a tool that declares an app.
pub(super) struct AppCall<'a> {
    pub(super) reconnector: &'a LiveClientReconnector,
    pub(super) server: &'a McpServer,
    pub(super) generation: u64,
    pub(super) client: Option<&'a Arc<McpClient>>,
    pub(super) lease: &'a McpConfigurationLease,
    pub(super) arguments: &'a Object,
    pub(super) result: &'a Value,
}

fn serde_object(value: &Object) -> serde_json::Map<String, serde_json::Value> {
    value.iter().map(|(key, value)| (key.to_owned(), serde_json::Value::from(value))).collect()
}

async fn read_resource(client: &Arc<McpClient>, uri: &str, timeout_ms: u64) -> Result<Value, McpError> {
    let mut params = Object::new();
    params.insert("uri", Value::from(uri));
    let options = CallOptions { timeout_ms: Some(timeout_ms), ..CallOptions::default() };
    read_mcp_resource(client.as_ref(), Value::Object(params), options).await
}

/// `mcpAppToolInfo`: the tool as an app's host context describes it, with bounded display fields.
fn mcp_app_tool_info(tool: &Value) -> McpAppToolInfo {
    let text = |key: &str, limit: usize| {
        let value = tool.get(key).and_then(Value::as_str).filter(|value| !value.trim().is_empty())?;
        Some(super::utf16_prefix(value, limit))
    };
    let schema = tool.get("inputSchema").and_then(Value::as_object);
    McpAppToolInfo {
        name: tool.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
        title: text("title", 1_024),
        description: text("description", 4_096),
        input_schema: schema
            .filter(|schema| {
                aiden_json::to_string(&Value::Object((*schema).clone())).encode_utf16().count() <= TOOL_SCHEMA_CHARS
            })
            .map(serde_object),
    }
}

/// `McpAppServerPortLike`: what one app request reaches on its own server.
pub struct McpAppServer {
    reconnector: LiveClientReconnector,
    server: McpServer,
    generation: u64,
    client: Arc<McpClient>,
    inventory: GuardedMcpInventory,
    configured: Vec<McpToolNamingServer>,
    lease: McpConfigurationLease,
}

impl McpAppServer {
    /// The tool as the server lists it now, or nothing when it no longer offers it.
    pub fn tool(&self, name: &str) -> Option<&Value> {
        self.inventory.tools.iter().find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
    }

    /// The tool's name as the model sees it: what hooks and approval rules match.
    pub fn agent_tool_name(&self, name: &str) -> String {
        let names = self.inventory.tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str));
        let inventory: Vec<String> = names.map(str::to_owned).collect();
        let server = McpToolNamingServer::new(self.server.id.clone(), self.server.name.clone());
        mcp_agent_tool_name(&server, name, &self.configured, &inventory)
    }

    /// `tools/call`, refused once the server's configuration changed.
    pub async fn call(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let options = McpGuardedCallOptions {
            call: CallOptions { timeout_ms: Some(MCP_TOOL_CALL_TIMEOUT_MS), ..CallOptions::default() },
            output_schema: McpOutputSchemaMode::Advisory,
            on_output_schema_diagnostic: None,
        };
        let params = McpToolCallParams { name: name.to_owned(), arguments: Some(arguments) };
        let call = |live: Arc<McpClient>| async move {
            self.lease.assert_current().map_err(McpError::io)?;
            Ok(guarded_mcp_tool_call(&self.inventory.guard, live.as_ref(), params, options).await?.to_value())
        };
        self.live(call).await
    }

    /// `resources/read`, refused once the server's configuration changed.
    pub async fn read(&self, uri: &str) -> Result<Value, String> {
        let read = |live: Arc<McpClient>| async move {
            self.lease.assert_current().map_err(McpError::io)?;
            read_resource(&live, uri, APP_READ_TIMEOUT_MS).await
        };
        self.live(read).await
    }

    async fn live<F, Fut>(&self, request: F) -> Result<Value, String>
    where
        F: FnOnce(Arc<McpClient>) -> Fut,
        Fut: Future<Output = Result<Value, McpError>>,
    {
        let live = self.reconnector.with_live_client(&self.server, self.generation, Some(&self.client), request).await;
        live.map_err(|error| error.message().to_owned())
    }
}

impl McpManager {
    /// `withMcpAppServer`: an app's own requests to its server, over the cached connection and
    /// inventory. Provider-authenticated and Composio servers need a live attended turn, so their
    /// apps cannot reach the server from here.
    pub async fn app_server(&self, server: &McpServer) -> Result<McpAppServer, String> {
        self.assert_open().map_err(|error| error.message().to_owned())?;
        if server.auth_provider.is_some() || aiden_composio::service_tool::is_composio_service_server(server) {
            return Err("This connector's apps can't reach their server from Aiden yet.".to_owned());
        }
        let text = |error: McpError| error.message().to_owned();
        // `withConfiguredMcp`: no connector is contacted before a pending cleanup finished.
        self.reconcile_for_admission()?;
        let lease = self.leases.acquire(&server.id)?;
        let (client, generation) = self.ensure_connected(server).await.map_err(text)?;
        let listing: Arc<dyn McpInventoryClient> = client.clone();
        let inventory =
            self.inventory_cache.load(&listing, inventory_reader(&client), None, false).await.map_err(text)?;
        lease.assert_current()?;
        let configured = naming_servers(&self.configured_servers(), std::slice::from_ref(server));
        let reconnector = self.live_reconnector();
        Ok(McpAppServer { reconnector, server: server.clone(), generation, client, inventory, configured, lease })
    }
}
