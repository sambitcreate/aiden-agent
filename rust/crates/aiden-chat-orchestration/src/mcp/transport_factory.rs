//! How [`super::McpManager`] turns a server record into a connected client: credentials, then the
//! server's runtime secrets, then its transport.

use std::sync::Arc;

use aiden_core::EnvSnapshot;
use aiden_mcp::connection::Current;
use aiden_mcp::credentials::resolve_mcp_connection_credentials;
use aiden_mcp::fetch_policy::{McpFetch, McpFetchPolicy, McpFetchPolicyOptions};
use aiden_mcp::http_transport::McpHttpTransport;
use aiden_mcp::mac_apps::desktop_stdio_launch;
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server};
use aiden_mcp::rpc::{McpClient, McpError, Transport};
use aiden_mcp::secret_groups::{McpServerSecretScope, register_live_mcp_server_secrets};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status_events::McpLiveStatusRegistry;
use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};

use super::cli_config::CliConfig;
use super::closing::StdioServers;
use super::{ManagerCredentialDeps, provider_auth};

/// Who a connection belongs to, and with it whose runtime secrets it registers.
pub(super) enum ConnectionOwner {
    /// The connection cache; the callback releases the client when its session is proven gone.
    Live(Arc<dyn Fn() + Send + Sync>),
    /// A disposable Settings probe.
    Probe(Arc<McpServerSecretScope>),
}

/// Everything `makeTransport` reads (`McpManager::transport_factory`), owned so a connection
/// attempt can resolve credentials and start its transport on the cache's own task.
#[derive(Clone)]
pub(super) struct TransportFactory {
    pub(super) env: EnvSnapshot,
    pub(super) oauth: Option<Arc<aiden_mcp_oauth::app::McpOAuthServices>>,
    pub(super) provider_auth: Option<Arc<provider_auth::McpProviderAuthService>>,
    pub(super) http_fetch: Arc<dyn McpFetch>,
    pub(super) status_registry: McpLiveStatusRegistry,
    pub(super) stdio: Arc<StdioServers>,
    /// Set for the servers of `aiden-mcp.json`.
    pub(super) cli: Option<CliConfig>,
}

impl TransportFactory {
    /// The transport for a resolved server (`makeTransport`): stdio with only the safe default
    /// environment plus the server's declared env, or Streamable HTTP through the MCP fetch policy
    /// (service headers stay on the service origin; non-public addresses are refused).
    pub(super) fn make_transport(
        &self,
        resolved: &McpServer,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Arc<dyn Transport>, McpError> {
        if resolved.transport == McpTransport::Stdio {
            // `desktopStdioLaunch`: a Mac app connector runs through the trusted launcher, which
            // verifies the app's signed bundle even if the approved pathname was replaced.
            let launch = desktop_stdio_launch(resolved, imcp_launcher_path).map_err(McpError::io)?;
            let transport = StdioTransport::new(McpStdioTransportOptions {
                command: launch.command,
                args: launch.args,
                env: launch.env,
                environment: self.env.clone(),
                ..McpStdioTransportOptions::default()
            });
            self.stdio.add(&transport);
            return Ok(transport);
        }
        let Some(url) = resolved.url.as_deref().filter(|url| !url.trim().is_empty()) else {
            return Err(McpError::io("This MCP server needs a URL."));
        };
        assert_mcp_preset_server(resolved, &McpPresetHost::current()).map_err(McpError::io)?;
        // Browser sign-in attaches the background provider (stored tokens, refreshed); a server
        // without a stored sign-in is not contacted and never opens a browser from a turn.
        if resolved.oauth && self.cli.is_none() {
            let Some(oauth) = self.oauth.clone() else {
                return Err(McpError::io(
                    "Authorize this server in Settings → Skills & Connectors → Connectors before connecting.",
                ));
            };
            if !oauth.sign_in_state(resolved).authorized {
                self.status_registry.background_sign_in_required(&resolved.id, false);
                return Err(McpError::auth_required(None)
                    .with_message(aiden_mcp_oauth::provider::McpOAuthSignInRequiredError.to_string()));
            }
            let transport: Arc<dyn Transport> = oauth.remote_transport(resolved, is_current)?;
            return Ok(transport);
        }
        let mut options = McpFetchPolicyOptions::new(url, Arc::clone(&self.http_fetch));
        for (name, value) in &resolved.headers {
            options.service_headers.set(name.clone(), value.clone());
        }
        options.is_current = Some(Arc::clone(&is_current));
        if let Some(cli) = self.cli.as_ref().filter(|_| resolved.oauth) {
            return Ok(McpHttpTransport::with_auth(url, McpFetchPolicy::new(options)?, cli.sign_ins.auth(resolved)));
        }
        if resolved.auth_provider.is_some() {
            // `mcpProviderAuthenticatedFetch`: the provider's saved key, only for a granted
            // connection, re-resolved on every request; a refusal is final (no browser, no retry).
            let Some(service) = self.provider_auth.clone() else {
                return Err(McpError::io(
                    "Approve this provider credential in Settings → Skills & Connectors → Connectors before connecting.",
                ));
            };
            let header = provider_auth::ProviderAuthHeader::new(service, resolved, is_current).map_err(McpError::io)?;
            let policy = McpFetchPolicy::new(options)?;
            return Ok(McpHttpTransport::with_auth(url, policy, Arc::new(header)));
        }
        let policy = McpFetchPolicy::new(options)?;
        Ok(McpHttpTransport::new(url, policy))
    }

    /// One attempt's connect (`connectMcpClient(client, makeTransport(await resolveAuth(server,
    /// isCurrent), isCurrent), mcpRequestDeadline(connectMs))`): credentials resolve inside the
    /// attempt, so the attempt's deadline also bounds credential resolution and transport start.
    pub(super) async fn connect(
        &self,
        server: &McpServer,
        deps: &ManagerCredentialDeps,
        client: &Arc<McpClient>,
        is_current: Current,
        owner: ConnectionOwner,
    ) -> Result<(), McpError> {
        let resolved = resolve_mcp_connection_credentials(server, deps).await.map_err(McpError::io)?;
        // Registered before the transport exists, so no server output is ever read unredacted.
        match &owner {
            ConnectionOwner::Live(_) => register_live_mcp_server_secrets(&resolved),
            ConnectionOwner::Probe(secrets) => secrets.replace(&resolved).map_err(McpError::io)?,
        }
        let transport = self.make_transport(&resolved, is_current)?;
        // `makeTransport(..., { onTerminalFailure: closed })`: a proven session loss releases the
        // cached client at once, before the transport finishes closing.
        if let ConnectionOwner::Live(on_terminal_failure) = owner {
            transport.set_terminal_failure_listener(on_terminal_failure);
        }
        client.connect(transport).await
    }
}

/// `imcpLauncherPath`: the `aiden-imcp-launcher` helper shipped beside the app executable.
fn imcp_launcher_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("aiden-imcp-launcher")))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "aiden-imcp-launcher".to_owned())
}
