//! Which of a Bot's connections a tool belongs to.
//!
//! A grant names its tool by what the tool looks like, so two accounts of one app give the same grant.
//! Main takes the first connection with such a tool (`mcp-action.ts:52-54`, `bot-tool-assembly.ts:436`);
//! an Always allowed for one account was then saved for the other. Here the tool's own server decides.

use std::collections::BTreeMap;

use aiden_bots::runtime_authority::{
    BotRuntimeConnectionAuthority, BotRuntimeEffectiveAuthority, BotRuntimeMcpToolAuthority,
};
use aiden_mcp::identity::McpAgentTool;

use crate::bot_tool_policy::BotToolFacts;
use crate::error::BotResult;

/// Each granted tool by its model-facing name, and the server behind each name.
pub(crate) type GrantedTools = (BTreeMap<String, BotRuntimeMcpToolAuthority>, BTreeMap<String, String>);

/// The server behind each model-facing tool name.
pub(crate) fn servers_by_tool(built: &[McpAgentTool]) -> BTreeMap<String, String> {
    let named = |tool: &McpAgentTool| Some((tool.name.clone(), tool.identity.as_ref()?.server_id.clone()));
    built.iter().filter_map(named).collect()
}

/// The connection that runs `tool_name`, granted as `grant`. Without the tool's server, only the one
/// connection that has such a tool counts; two of them are never guessed between.
pub(crate) fn serving_connection<'a>(
    facts: &BotToolFacts,
    authority: &'a BotRuntimeEffectiveAuthority,
    tool_name: &str,
    grant: &BotRuntimeMcpToolAuthority,
) -> BotResult<Option<&'a BotRuntimeConnectionAuthority>> {
    if let Some(server_of) = &facts.mcp_tool_server {
        let server = server_of(tool_name)?;
        return Ok(authority.connections.iter().find(|connection| Some(&connection.source_id) == server.as_ref()));
    }
    let mut owners = authority
        .connections
        .iter()
        .filter(|connection| connection.tools.iter().any(|tool| tool.tool_id == grant.tool_id));
    let first = owners.next();
    Ok(if owners.next().is_none() { first } else { None })
}
