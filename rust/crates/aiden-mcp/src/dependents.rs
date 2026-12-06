//! `main/services/mcp-dependents.ts`: read-only lookup of what stops working when an MCP server is
//! renamed away, disabled or removed.

/// `McpDependent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpDependent {
    /// Id of the dependent.
    pub id: String,
    /// Display name.
    pub name: String,
}

/// What removing one server breaks (`McpServerDependents`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpServerDependents {
    /// Scheduled tasks whose approved scope names it.
    pub schedules: Vec<McpDependent>,
    /// Bots with Custom access to one of its connections.
    pub bots: Vec<McpDependent>,
}

/// A scheduled task's MCP scope (`ScheduledTaskScope`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduledTaskScope {
    /// Task id.
    pub id: String,
    /// Task name.
    pub name: String,
    /// Approved exact server ids.
    pub mcp_server_ids: Option<Vec<String>>,
    /// Main-owned bindings.
    pub mcp_server_bindings: Option<Vec<String>>,
}

/// `scheduledTasksUsingMcpServer`: tasks whose approved MCP scope names this server.
pub fn scheduled_tasks_using_mcp_server(server_id: &str, tasks: &[ScheduledTaskScope]) -> Vec<McpDependent> {
    tasks
        .iter()
        .filter(|task| {
            task.mcp_server_ids.as_ref().is_some_and(|ids| ids.iter().any(|id| id == server_id))
                || task.mcp_server_bindings.as_ref().is_some_and(|ids| ids.iter().any(|id| id == server_id))
        })
        .map(|task| McpDependent { id: task.id.clone(), name: task.name.clone() })
        .collect()
}

/// The Custom access binding of one Bot (`customBinding`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotConnectorBinding {
    /// Connection source ids.
    pub connections: Vec<BotConnection>,
}

/// One entry of a Bot's Custom access binding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotConnection {
    /// Configured server id the connection came from.
    pub source_id: String,
}

/// `botsGrantingMcpServer`: Bots with Custom access to one of this server's connections.
pub async fn bots_granting_mcp_server<F, Fut>(
    server_id: &str,
    bots: &[McpDependent],
    custom_binding: F,
) -> Vec<McpDependent>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Option<BotConnectorBinding>>,
{
    let mut dependents = Vec::new();
    for bot in bots {
        let binding = custom_binding(bot.id.clone()).await;
        if binding.is_some_and(|binding| binding.connections.iter().any(|connection| connection.source_id == server_id))
        {
            dependents.push(bot.clone());
        }
    }
    dependents
}
