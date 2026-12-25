//! One child's read-only MCP tools: each server is inspected once, on its first call. Every call
//! still re-checks the live tool.

use std::sync::Arc;

use aiden_subagent_tools::mcp::read::ReadOnlySubagentMcpTool;
use aiden_subagents::authority_v2::SubagentMcpScopeV2;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::DesktopSubagentTools;
use super::child_grant::ChildGrant;

/// The read tools a child was granted, built per server when first used.
pub struct ChildMcpReadTools {
    tools: Arc<DesktopSubagentTools>,
    grant: ChildGrant,
    signal: CancellationToken,
    servers: Vec<(SubagentMcpScopeV2, OnceCell<Vec<ReadOnlySubagentMcpTool>>)>,
}

impl ChildMcpReadTools {
    /// Keeps `scopes` for one child; contacts no server yet.
    #[must_use]
    pub fn new(
        tools: Arc<DesktopSubagentTools>,
        grant: ChildGrant,
        scopes: Vec<SubagentMcpScopeV2>,
        signal: CancellationToken,
    ) -> Self {
        Self { tools, grant, signal, servers: scopes.into_iter().map(|scope| (scope, OnceCell::new())).collect() }
    }

    /// Whether the child was granted this tool for reading.
    #[must_use]
    pub fn grants(&self, server_id: &str, tool_name: &str) -> bool {
        self.servers
            .iter()
            .any(|(scope, _)| scope.server_id == server_id && scope.tools.iter().any(|t| t.tool_name() == tool_name))
    }

    /// The live tool. A failed inspection isn't kept, so the next call tries again.
    ///
    /// # Errors
    /// Returns the inspection's failure, or that the server no longer offers the tool.
    pub async fn tool(&self, server_id: &str, tool_name: &str) -> Result<&ReadOnlySubagentMcpTool, String> {
        let unavailable = || "Subagent MCP read tool is unavailable.".to_owned();
        let (scope, built) =
            self.servers.iter().find(|(scope, _)| scope.server_id == server_id).ok_or_else(unavailable)?;
        let tools = built
            .get_or_try_init(|| {
                self.tools.build_child_mcp_read_tools(&self.grant, vec![scope.clone()], self.signal.clone())
            })
            .await?;
        tools.iter().find(|tool| tool.label == tool_name).ok_or_else(unavailable)
    }
}
