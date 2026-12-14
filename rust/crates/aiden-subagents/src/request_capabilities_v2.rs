//! Host resolution and bounded logical projection of model-requested subagent capabilities
//! (1:1 port of `main/services/subagents/request-capabilities-v2.ts`).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::authority_v2::{
    MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE, SubagentCapabilitySetV2, SubagentMcpScopeV2, SubagentMcpToolScopeV2,
};
use crate::contracts::{SubagentRequestedCapabilities, SubagentRequestedMcpScope};

pub const MAX_SUBAGENT_MODEL_MCP_TOOLS: usize = 64;
pub const MAX_SUBAGENT_MODEL_MCP_NAME_BYTES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRequestableMcpInventoryV2 {
    pub server_id: String,
    pub tools: Vec<String>,
}

fn bound_mcp_inventory_by_effect(scopes: &[SubagentMcpScopeV2], read_only: bool) -> Vec<SubagentMcpScopeV2> {
    let mut total_tools = 0usize;
    let mut total_name_bytes = 0usize;
    let mut bounded = Vec::new();
    let mut sorted_scopes = scopes.to_vec();
    sorted_scopes.sort_by(|a, b| a.server_id.cmp(&b.server_id));

    for scope in sorted_scopes {
        let server_bytes = scope.server_id.len();
        let mut filtered: Vec<SubagentMcpToolScopeV2> =
            scope.tools.into_iter().filter(|t| t.is_read() == read_only).collect();
        filtered.sort_by(|a, b| a.tool_name().cmp(b.tool_name()));

        let mut tools = Vec::new();
        for tool in filtered {
            if tools.len() >= MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE || total_tools >= MAX_SUBAGENT_MODEL_MCP_TOOLS {
                break;
            }
            let name_bytes = tool.tool_name().len();
            let server_cost = if tools.is_empty() { server_bytes } else { 0 };
            if total_name_bytes + server_cost + name_bytes > MAX_SUBAGENT_MODEL_MCP_NAME_BYTES {
                continue;
            }
            total_name_bytes += server_cost + name_bytes;
            total_tools += 1;
            tools.push(tool);
        }
        if !tools.is_empty() {
            bounded.push(SubagentMcpScopeV2 {
                server_id: scope.server_id,
                connection_fingerprint: scope.connection_fingerprint,
                tools,
            });
        }
        if total_tools >= MAX_SUBAGENT_MODEL_MCP_TOOLS {
            break;
        }
    }
    bounded
}

/// Deterministic ceiling shared by exact read authority availability and model projection
/// (`boundSubagentMcpInventoryV2`).
pub fn bound_subagent_mcp_inventory_v2(scopes: &[SubagentMcpScopeV2]) -> Vec<SubagentMcpScopeV2> {
    bound_mcp_inventory_by_effect(scopes, true)
}

/// Safe logical read-only MCP projection for the model (`projectRequestableSubagentMcpInventoryV2`).
pub fn project_requestable_subagent_mcp_inventory_v2(
    scopes: &[SubagentMcpScopeV2],
) -> Vec<SubagentRequestableMcpInventoryV2> {
    let mut out: Vec<SubagentRequestableMcpInventoryV2> = bound_subagent_mcp_inventory_v2(scopes)
        .into_iter()
        .filter_map(|scope| {
            let mut tools: Vec<String> = scope.tools.iter().map(|t| t.tool_name().to_owned()).collect();
            tools.sort();
            if tools.is_empty() {
                None
            } else {
                Some(SubagentRequestableMcpInventoryV2 { server_id: scope.server_id, tools })
            }
        })
        .collect();
    out.sort_by(|a, b| a.server_id.cmp(&b.server_id));
    out
}

/// Safe logical mutating MCP projection (`projectRequestableSubagentMcpMutationInventoryV2`).
pub fn project_requestable_subagent_mcp_mutation_inventory_v2(
    scopes: &[SubagentMcpScopeV2],
) -> Vec<SubagentRequestableMcpInventoryV2> {
    let mut out: Vec<SubagentRequestableMcpInventoryV2> = bound_mcp_inventory_by_effect(scopes, false)
        .into_iter()
        .filter_map(|scope| {
            let mut tools: Vec<String> = scope.tools.iter().map(|t| t.tool_name().to_owned()).collect();
            tools.sort();
            if tools.is_empty() {
                None
            } else {
                Some(SubagentRequestableMcpInventoryV2 { server_id: scope.server_id, tools })
            }
        })
        .collect();
    out.sort_by(|a, b| a.server_id.cmp(&b.server_id));
    out
}

fn exact_requested_mcp_scopes(
    requested: &[SubagentRequestedMcpScope],
    inventory: &[SubagentMcpScopeV2],
    read_only: bool,
) -> Result<Vec<SubagentMcpScopeV2>, String> {
    let configured: HashMap<&str, &SubagentMcpScopeV2> = inventory.iter().map(|s| (s.server_id.as_str(), s)).collect();
    let mut out = Vec::with_capacity(requested.len());
    for req in requested {
        let Some(&server) = configured.get(req.server_id.as_str()) else {
            return Err(format!("Requested subagent MCP server {:?} is unavailable.", req.server_id));
        };
        let tool_map: HashMap<&str, &SubagentMcpToolScopeV2> =
            server.tools.iter().map(|t| (t.tool_name(), t)).collect();
        let mut resolved_tools = Vec::with_capacity(req.tools.len());
        for tool_name in &req.tools {
            let Some(&tool) = tool_map.get(tool_name.as_str()) else {
                let kind = if read_only { "read" } else { "mutation" };
                return Err(format!(
                    "Requested subagent MCP {kind} tool {:?} is stale, unavailable, or in the wrong lane.",
                    format!("{}:{tool_name}", req.server_id)
                ));
            };
            if tool.is_read() != read_only {
                let kind = if read_only { "read" } else { "mutation" };
                return Err(format!(
                    "Requested subagent MCP {kind} tool {:?} is stale, unavailable, or in the wrong lane.",
                    format!("{}:{tool_name}", req.server_id)
                ));
            }
            resolved_tools.push(tool.clone());
        }
        out.push(SubagentMcpScopeV2 {
            server_id: server.server_id.clone(),
            connection_fingerprint: server.connection_fingerprint.clone(),
            tools: resolved_tools,
        });
    }
    Ok(out)
}

/// Resolves logical model capability requests against live host-owned MCP inventory
/// (`resolveRequestedSubagentCapabilitiesV2`).
pub fn resolve_requested_subagent_capabilities_v2(
    requested: &SubagentRequestedCapabilities,
    mcp_inventory: &[SubagentMcpScopeV2],
) -> Result<SubagentCapabilitySetV2, String> {
    let requested_reads: HashSet<String> =
        requested.mcp.iter().flat_map(|s| s.tools.iter().map(move |t| format!("{}\0{t}", s.server_id))).collect();
    if let Some(ref muts) = requested.mcp_mutations
        && muts.iter().any(|s| s.tools.iter().any(|t| requested_reads.contains(&format!("{}\0{t}", s.server_id))))
    {
        return Err("Subagent MCP read and mutation requests must be disjoint.".to_owned());
    }
    let mut exact = exact_requested_mcp_scopes(&requested.mcp, mcp_inventory, true)?;
    exact.extend(exact_requested_mcp_scopes(requested.mcp_mutations.as_deref().unwrap_or(&[]), mcp_inventory, false)?);

    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, SubagentMcpScopeV2> = HashMap::new();
    for scope in exact {
        if let Some(existing) = merged.get_mut(&scope.server_id) {
            if existing.connection_fingerprint != scope.connection_fingerprint {
                return Err(format!("Requested subagent MCP server {:?} changed.", scope.server_id));
            }
            existing.tools.extend(scope.tools);
        } else {
            order.push(scope.server_id.clone());
            merged.insert(scope.server_id.clone(), scope);
        }
    }
    let mcp = order.into_iter().filter_map(|id| merged.remove(&id)).collect();
    Ok(SubagentCapabilitySetV2 {
        workspace_read: requested.workspace_read,
        workspace_write: requested.workspace_write,
        shell: requested.shell == Some(true),
        web: requested.web,
        delegation: requested.delegate == Some(true),
        mcp,
    })
}
