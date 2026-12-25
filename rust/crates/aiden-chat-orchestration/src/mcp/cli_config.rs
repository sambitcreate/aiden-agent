//! The connectors of `aiden-mcp.json` (`createCliMcpPool` in `packages/cli/src/mcp.ts`). The person
//! writes that list with `aiden mcp`, so a listed command needs no approval, and signs in with
//! `aiden mcp login`. Another process can change both, which ends no lease here: each connection and
//! each call reads them again.

use std::sync::Arc;

use aiden_mcp::credentials::mcp_credential_connection_snapshot;
use aiden_mcp::http_transport::HttpAuthProvider;
use aiden_mcp::rpc::McpError;
use aiden_mcp::server::McpServer;
use async_trait::async_trait;

use super::{McpManager, McpServersLoader};

/// The browser sign-ins `aiden mcp login` saved.
#[async_trait]
pub trait CliMcpSignIns: Send + Sync {
    /// Tells the sign-in of `server` from the next one; renewed tokens keep it. `Err` says what to do
    /// without one.
    async fn incarnation(&self, server: &McpServer) -> Result<String, String>;

    /// What a connection to `server` sends, and how it recovers from a refused token.
    fn auth(&self, server: &McpServer) -> Arc<dyn HttpAuthProvider>;
}

/// The list a manager's servers come from, and their sign-ins.
#[derive(Clone)]
pub(super) struct CliConfig {
    pub(super) servers: McpServersLoader,
    pub(super) sign_ins: Arc<dyn CliMcpSignIns>,
}

/// What a connection to `server` may be used for (`connectionKey`): its settings and, for a server of
/// `aiden-mcp.json`, its sign-in. `Err` when that server is off, gone, changed or signed out.
pub(super) async fn connection_key(cli: Option<&CliConfig>, server: &McpServer) -> Result<String, McpError> {
    let settings = aiden_json::to_string(&mcp_credential_connection_snapshot(server));
    let Some(cli) = cli else { return Ok(settings) };
    if !server.enabled || !(cli.servers)().contains(server) {
        return Err(McpError::io("MCP connection changed or was disabled."));
    }
    if !server.oauth {
        return Ok(settings);
    }
    let sign_in = cli.sign_ins.incarnation(server).await.map_err(McpError::io)?;
    Ok(format!("{settings}\0{sign_in}"))
}

impl McpManager {
    /// For `aiden serve` and `aiden run`: the servers are those of their own `aiden-mcp.json`.
    #[must_use]
    pub fn with_cli_config(mut self, sign_ins: Arc<dyn CliMcpSignIns>) -> Self {
        self.cli = Some(CliConfig { servers: Arc::clone(&self.servers_loader), sign_ins });
        self
    }
}
