//! Every connector tool one helper was granted, as its model is told about them
//! (`subagent-tool-assembly.ts` with `inspectSubagentMcpScopesConcurrently`).

use super::{
    CreateReadOnlySubagentMcpToolsInput, HashSet, MAX_SUBAGENT_MCP_SCOPES, MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE, Object,
    ReadOnlySubagentMcpTool, SubagentMcpReadError, SubagentMcpReadErrorCode, SubagentMcpScopeV2,
    SubagentMcpToolScopeV2, assert_read_binding, bounded_policy, inspect_remote_scopes, is_exact_hash,
    is_safe_subagent_identifier, mutation_drift_err, read_only_tool, subagent_mcp_agent_tool_name_for_binding,
};

/// A granted tool that changes something: only its declaration, since the mutation broker runs it.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentMcpMutationTool {
    pub name: String,
    pub server_id: String,
    pub tool_name: String,
    pub description: String,
    pub parameters: Object,
}

/// A helper's connector tools.
pub struct SubagentMcpChildTools {
    pub reads: Vec<ReadOnlySubagentMcpTool>,
    pub mutations: Vec<SubagentMcpMutationTool>,
}

/// Every scope is checked before the first network session opens, so a bad one costs nothing.
fn validate_scopes(scopes: &[SubagentMcpScopeV2]) -> Result<(), SubagentMcpReadError> {
    let invalid = |message: &str| SubagentMcpReadError::new(SubagentMcpReadErrorCode::InvalidBinding, message);
    if scopes.len() > MAX_SUBAGENT_MCP_SCOPES {
        return Err(invalid("MCP read scope exceeded its limit."));
    }
    let mut server_ids = HashSet::new();
    for scope in scopes {
        if !server_ids.insert(scope.server_id.as_str())
            || scope.tools.is_empty()
            || scope.tools.len() > MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE
        {
            return Err(invalid("MCP read scope was invalid."));
        }
        let mut tool_names = HashSet::new();
        for binding in &scope.tools {
            if binding.is_read() {
                assert_read_binding(scope, binding)?;
            } else if !is_safe_subagent_identifier(&scope.server_id)
                || !is_exact_hash(&scope.connection_fingerprint)
                || !is_safe_subagent_identifier(binding.tool_name())
                || !is_exact_hash(binding.schema_hash())
            {
                return Err(invalid("MCP mutation binding was invalid."));
            }
            if !tool_names.insert(binding.tool_name()) {
                return Err(invalid("MCP binding was duplicated."));
            }
        }
    }
    Ok(())
}

/// Looks at each granted server once, all at the same time, and declares its granted tools with the
/// schemas the servers publish now. Fails when a server or a tool is no longer what was granted.
///
/// # Errors
/// Returns why a grant is invalid, or that a server is gone, changed, or did not answer in time.
pub async fn create_subagent_mcp_child_tools(
    input: CreateReadOnlySubagentMcpToolsInput,
) -> Result<SubagentMcpChildTools, SubagentMcpReadError> {
    let policy = bounded_policy(input.policy)?;
    validate_scopes(&input.scopes)?;
    let peers: Vec<String> = match &input.peer_server_ids {
        Some(peers) => peers.clone(),
        None => input.scopes.iter().map(|scope| scope.server_id.clone()).collect(),
    };
    let inspected = inspect_remote_scopes(&input, policy.timeout_ms).await?;
    let mut tools = SubagentMcpChildTools { reads: Vec::new(), mutations: Vec::new() };
    let mut names = HashSet::new();
    for (scope, remote_tools) in input.scopes.iter().zip(inspected) {
        for binding in &scope.tools {
            let remote = remote_tools.get(binding.tool_name()).ok_or_else(mutation_drift_err)?;
            let name = subagent_mcp_agent_tool_name_for_binding(&scope.server_id, binding.tool_name(), &peers);
            if !names.insert(name.clone()) {
                return Err(SubagentMcpReadError::new(
                    SubagentMcpReadErrorCode::InvalidBinding,
                    "MCP child tool name was duplicated.",
                ));
            }
            match binding {
                SubagentMcpToolScopeV2::Read { .. } => {
                    tools.reads.push(read_only_tool(&input, &policy, scope, binding, name, remote));
                }
                SubagentMcpToolScopeV2::Mutating { tool_name, .. } => tools.mutations.push(SubagentMcpMutationTool {
                    name,
                    server_id: scope.server_id.clone(),
                    tool_name: tool_name.clone(),
                    description: "Mutate data through one exact configured remote MCP tool after attended one-shot approval. The server controls the effect; rollback and automatic retry are unavailable.".to_owned(),
                    parameters: remote.input_schema.clone(),
                }),
            }
        }
    }
    Ok(tools)
}
