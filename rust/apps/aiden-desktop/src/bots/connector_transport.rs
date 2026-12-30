//! Credentials and transport of a Bot connector connection, for the foreground Composio probe and
//! the connector watch hosts.

use std::sync::Arc;

use aiden_chat_orchestration::mcp::controls::{McpSecretStore, resolve_stored_field_secrets};
use aiden_core::EnvSnapshot;
use aiden_mcp::credentials::McpConnectionCredentialDependencies;
use aiden_mcp::fetch_policy::{McpFetchPolicy, McpFetchPolicyOptions, SystemFetch};
use aiden_mcp::http_transport::McpHttpTransport;
use aiden_mcp::mac_apps::{McpMacAppProbe, SystemMacAppProbe, desktop_stdio_launch};
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server, preset_secret_id};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};
use async_trait::async_trait;

fn launcher_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("aiden-imcp-launcher")))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "aiden-imcp-launcher".to_owned())
}

/// Real credential dependencies for a Bot connector or the foreground Composio probe.
pub(super) struct DesktopCredentialDeps {
    pub(super) secrets: Option<Arc<dyn McpSecretStore>>,
    pub(super) approvals: Option<Arc<aiden_mcp::approvals::McpStdioApprovalStore>>,
    pub(super) is_current: Arc<dyn Fn() -> bool + Send + Sync>,
}

#[async_trait]
impl McpConnectionCredentialDependencies for DesktopCredentialDeps {
    async fn is_launch_approved(&self, server: &McpServer) -> bool {
        match &self.approvals {
            Some(approvals) => approvals.is_approved(server).await,
            None => false,
        }
    }

    async fn is_mac_app_open(&self, preset: &aiden_mcp::catalog::ConnectorCatalogEntry) -> bool {
        match &preset.mac_app {
            Some(app) => SystemMacAppProbe::new().is_running(&app.process_name).await,
            None => true,
        }
    }

    async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
        match &self.secrets {
            Some(store) => resolve_stored_field_secrets(store.as_ref(), server),
            None if aiden_mcp::secrets::mcp_field_secret_markers(server).is_empty() => Ok(server.clone()),
            None => Err("This connector’s saved values are in secure storage, which isn’t available here.".to_owned()),
        }
    }

    async fn preset_key(&self, server: &McpServer, binding: &str) -> Option<String> {
        self.secrets.as_ref()?.legacy_provider_key(&preset_secret_id(&server.id), binding)
    }

    fn is_current(&self) -> bool {
        (self.is_current)()
    }

    fn missing_key(&self, preset_name: &str) -> String {
        format!("{preset_name} needs an API key — add one in Settings → Skills & Connectors → Connectors.")
    }

    fn host(&self) -> McpPresetHost {
        McpPresetHost::current()
    }
}

/// Builds the real transport for a resolved MCP server record.
pub(super) fn build_mcp_transport(
    server: &McpServer,
    environment: &EnvSnapshot,
    is_current: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<Arc<dyn aiden_mcp::rpc::Transport>, String> {
    if server.transport == McpTransport::Stdio {
        let launch = desktop_stdio_launch(server, launcher_path)?;
        return Ok(StdioTransport::new(McpStdioTransportOptions {
            command: launch.command,
            args: launch.args,
            env: launch.env,
            environment: environment.clone(),
            ..McpStdioTransportOptions::default()
        }));
    }
    let Some(url) = server.url.as_deref().filter(|url| !url.trim().is_empty()) else {
        return Err("This MCP server needs a URL.".to_owned());
    };
    assert_mcp_preset_server(server, &McpPresetHost::current()).map_err(|error| error.to_string())?;
    let mut options = McpFetchPolicyOptions::new(url, SystemFetch::new());
    for (name, value) in &server.headers {
        options.service_headers.set(name.clone(), value.clone());
    }
    options.is_current = Some(is_current);
    let policy = McpFetchPolicy::new(options).map_err(|error| error.message().to_owned())?;
    Ok(McpHttpTransport::new(url, policy))
}
