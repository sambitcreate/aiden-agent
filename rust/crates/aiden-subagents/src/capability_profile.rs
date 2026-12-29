//! Positive capability profile intersection (`main/services/subagents/capability-profile.ts`
//! and `capability-tools.ts`).

use std::collections::HashSet;

use aiden_json::Value;

use crate::wire::SubagentRole;

/// All built-in V1/V2 subagent roles (`SUBAGENT_ROLES`).
pub const SUBAGENT_ROLES: [&str; 4] = ["scout", "planner", "reviewer", "implementer"];

/// The 4 positive read/search coding tool names (`SUBAGENT_READ_TOOL_NAMES`).
pub const SUBAGENT_READ_TOOL_NAMES: [&str; 4] = ["read_file", "list_dir", "glob", "grep"];

/// Raw capability request at the runtime boundary (`SubagentCapabilityRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentCapabilityRequest {
    pub kind: String,
    pub role: String,
    pub feature_policy: Option<Vec<String>>,
    pub inherited_ceiling: Option<Vec<String>>,
}

/// Resolved capability profile (`ResolvedCapabilityProfile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCapabilityProfile {
    pub role: SubagentRole,
    pub tools: Vec<&'static str>,
}

/// `isSubagentRole(role)`.
pub fn is_subagent_role(role: &str) -> bool {
    SUBAGENT_ROLES.contains(&role)
}

/// `inheritedSubagentReadToolCeiling(excludedToolNames)`.
pub fn inherited_subagent_read_tool_ceiling(excluded: Option<&HashSet<String>>) -> Vec<&'static str> {
    SUBAGENT_READ_TOOL_NAMES.iter().copied().filter(|name| excluded.is_none_or(|set| !set.contains(*name))).collect()
}

fn parse_optional_string_array(value: Option<&Value>, field: &str) -> Result<Option<Vec<String>>, String> {
    let Some(v) = value else {
        return Ok(None);
    };
    let Some(arr) = v.as_array() else {
        return Err(format!("Invalid subagent capability {field}."));
    };
    if arr.len() > 32 {
        return Err(format!("Invalid subagent capability {field}."));
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(s) = entry.as_str() else {
            return Err(format!("Invalid subagent capability {field}."));
        };
        out.push(s.to_owned());
    }
    Ok(Some(out))
}

/// `parseSubagentCapabilityRequest(input)`.
pub fn parse_subagent_capability_request(input: &Value) -> Result<SubagentCapabilityRequest, String> {
    let Some(obj) = input.as_object() else {
        return Err("Invalid subagent capability profile.".to_owned());
    };
    if obj.get("kind").and_then(Value::as_str) != Some("subagent") {
        return Err("Invalid subagent capability profile.".to_owned());
    }
    let Some(role) = obj.get("role").and_then(Value::as_str) else {
        return Err("Invalid subagent capability profile.".to_owned());
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "kind" | "role" | "featurePolicy" | "inheritedCeiling") {
            return Err("Invalid subagent capability profile fields.".to_owned());
        }
    }
    Ok(SubagentCapabilityRequest {
        kind: "subagent".to_owned(),
        role: role.to_owned(),
        feature_policy: parse_optional_string_array(obj.get("featurePolicy"), "featurePolicy")?,
        inherited_ceiling: parse_optional_string_array(obj.get("inheritedCeiling"), "inheritedCeiling")?,
    })
}

fn known_tool_set(values: &[String]) -> HashSet<&'static str> {
    let mut known = HashSet::new();
    for v in values {
        if let Some(&matched) = SUBAGENT_READ_TOOL_NAMES.iter().find(|&&n| n == v.as_str()) {
            known.insert(matched);
        }
    }
    known
}

/// `resolveCapabilityProfile(request, parentPermission)`.
pub fn resolve_capability_profile(
    request: &SubagentCapabilityRequest,
    parent_permission: &str,
) -> Result<ResolvedCapabilityProfile, String> {
    if !matches!(parent_permission, "full" | "ask" | "none") {
        return Err("Invalid parent workspace permission for subagent capabilities.".to_owned());
    }
    if request.kind != "subagent" {
        return Err("Invalid subagent capability profile kind.".to_owned());
    }
    let role = SubagentRole::parse(&request.role).ok_or_else(|| "Unknown subagent role.".to_owned())?;
    if parent_permission == "none" {
        return Ok(ResolvedCapabilityProfile { role, tools: Vec::new() });
    }
    let all: Vec<String> = SUBAGENT_READ_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect();
    let feature_tools = known_tool_set(request.feature_policy.as_deref().unwrap_or(&all));
    let inherited_tools = known_tool_set(request.inherited_ceiling.as_deref().unwrap_or(&all));
    let tools = SUBAGENT_READ_TOOL_NAMES
        .iter()
        .copied()
        .filter(|name| feature_tools.contains(name) && inherited_tools.contains(name))
        .collect();
    Ok(ResolvedCapabilityProfile { role, tools })
}

/// Output of [`build_subagent_capability_tools`].
pub struct BuiltSubagentCapabilityTools {
    pub profile: ResolvedCapabilityProfile,
    pub tools: Vec<aiden_tools::seam::ToolSpec>,
}

/// Builds the positive subset of subagent coding tools without constructing the workspace when
/// the resolved intersection is empty (`buildSubagentCapabilityTools`). `owner_key` names whose file
/// reads these are; without one it is the folder.
pub fn build_subagent_capability_tools(
    workspace_root: &std::path::Path,
    permission: &str,
    capability_profile: &SubagentCapabilityRequest,
    owner_key: Option<&str>,
) -> Result<BuiltSubagentCapabilityTools, String> {
    let profile = resolve_capability_profile(capability_profile, permission)?;
    if profile.tools.is_empty() {
        return Ok(BuiltSubagentCapabilityTools { profile, tools: Vec::new() });
    }
    let mut allowed = Vec::new();
    for &name in &profile.tools {
        match name {
            "read_file" => allowed.push(aiden_tools::subagent_coding::SubagentToolName::ReadFile),
            "list_dir" => allowed.push(aiden_tools::subagent_coding::SubagentToolName::ListDir),
            "glob" => allowed.push(aiden_tools::subagent_coding::SubagentToolName::Glob),
            "grep" => allowed.push(aiden_tools::subagent_coding::SubagentToolName::Grep),
            _ => {}
        }
    }
    let tools = aiden_tools::subagent_coding::build_subagent_coding_tools(
        workspace_root,
        &allowed,
        aiden_tools::subagent_coding::SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::owned_by(
            owner_key.map_or_else(|| format!("workspace-root:{}", workspace_root.display()), str::to_owned),
        ),
    )
    .map_err(|e| e.to_string())?;
    Ok(BuiltSubagentCapabilityTools { profile, tools })
}

/// Explicit tool-assembly mode matching `assembleAgentTools` in `agent-tool-assembly.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentToolAssemblyMode {
    Main,
    Subagent,
}

/// Ambient service probes (never called in `Subagent` mode).
pub struct AmbientToolSources<'a> {
    pub configured_mcp_tools: &'a mut dyn FnMut(),
    pub web_search_tool_for_generation: &'a mut dyn FnMut(),
    pub skills_enabled: &'a mut dyn FnMut(),
    pub skill_snapshot: &'a mut dyn FnMut(),
}

/// Input to [`assemble_agent_tools_for_mode`].
pub struct AssembleAgentToolsInput<'a> {
    pub mode: Option<AgentToolAssemblyMode>,
    pub workspace_root: &'a std::path::Path,
    pub permission: &'a str,
    pub has_capability_profile_key: bool,
    pub capability_profile: Option<&'a SubagentCapabilityRequest>,
    pub create_subagent_tool: Option<&'a mut dyn FnMut()>,
    /// `ownerKey`: whose file reads these are.
    pub owner_key: Option<&'a str>,
}

/// Resolves child capability tools before touching ambient services or parent factories
/// (`assembleAgentTools` subagent boundary).
pub fn assemble_agent_tools_for_mode(
    input: AssembleAgentToolsInput<'_>,
    sources: &mut AmbientToolSources<'_>,
) -> Result<Vec<aiden_tools::seam::ToolSpec>, String> {
    if input.mode != Some(AgentToolAssemblyMode::Subagent) {
        if input.has_capability_profile_key {
            return Err("Subagent capabilities require the explicit subagent tool mode.".to_owned());
        }
        (sources.configured_mcp_tools)();
        (sources.web_search_tool_for_generation)();
        (sources.skills_enabled)();
        (sources.skill_snapshot)();
        if let Some(factory) = input.create_subagent_tool {
            factory();
        }
        return Ok(Vec::new());
    }
    let Some(profile) = input.capability_profile else {
        return Err("Subagent mode requires a capability profile.".to_owned());
    };
    let built = build_subagent_capability_tools(input.workspace_root, input.permission, profile, input.owner_key)?;
    Ok(built.tools)
}
