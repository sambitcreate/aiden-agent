//! Building one turn's MCP agent tools from real `tools/list` entries (`mcp.ts:agentContextFor`
//! and `main/services/mcp-exposure.ts`). Servers are merged with
//! [`crate::discovery::merge_mcp_server_discovery`].

use aiden_json::Value;

use crate::exposure::{McpServerExposurePlan, mark_mcp_tool_exposure};
use crate::identity::{McpAgentTool, McpAgentToolDescriptor, McpAgentToolIdentity, ToolDiscoveryMetadata};
use crate::schema::normalize_mcp_tool_input_schema;
use crate::server::McpServer;

/// The namespace record one server's tools share (`mcp.ts`: `mcp:` + the first 24 hex digits of
/// `sha256(server.id)`).
pub fn mcp_namespace(server_id: &str) -> String {
    let digest = aiden_fs::sha256::sha256_hex(server_id.as_bytes());
    format!("mcp:{}", &digest[..24])
}

/// What a `tools/list` entry says about one tool, as the builder reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct McpRemoteToolEntry<'a> {
    /// Display title.
    pub title: Option<&'a str>,
    /// Model-facing description.
    pub description: Option<&'a str>,
    /// Raw input schema (normalized for the provider).
    pub input_schema: Option<&'a Value>,
    /// Declared output schema.
    pub output_schema: Option<&'a Value>,
}

/// One built MCP tool (`buildServerTools` in `mcp-exposure.test.ts`): generated name, identity,
/// the remote descriptor, bounded description and the normalized provider schema.
pub fn build_mcp_tool(
    server: &McpServer,
    tool_name: &str,
    generated_name: String,
    discovery: &ToolDiscoveryMetadata,
    plan: &McpServerExposurePlan,
    entry: McpRemoteToolEntry<'_>,
) -> McpAgentTool {
    let presentation = crate::result::mcp_agent_tool_presentation(
        &server.name,
        tool_name,
        entry.title,
        entry.description,
        entry.output_schema,
    );
    let tool = McpAgentTool {
        name: generated_name,
        label: Some(presentation.label),
        description: presentation.description,
        identity: Some(McpAgentToolIdentity { server_id: server.id.clone(), tool_name: tool_name.to_owned() }),
        descriptor: Some(McpAgentToolDescriptor {
            name: tool_name.to_owned(),
            description: entry.description.map(str::to_owned),
            input_schema: entry.input_schema.map(normalize_mcp_tool_input_schema),
            output_schema: entry.output_schema.cloned(),
            annotations: None,
            execution: None,
        }),
        ..McpAgentTool::default()
    };
    mark_mcp_tool_exposure(tool, discovery.clone(), plan)
}
