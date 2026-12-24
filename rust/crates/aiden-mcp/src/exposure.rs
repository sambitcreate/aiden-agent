//! `renderer/shared/mcp-exposure.ts` + `main/services/mcp-exposure.ts`: how an MCP server's tools
//! reach the model (`auto`, `direct`, `hidden`), the withheld tool names, and the plan that turns
//! one inventory into agent tools.

use aiden_json::Value;

use crate::identity::McpAgentTool;

/// `MCP_EXPOSURES`.
pub const MCP_EXPOSURES: [McpExposure; 3] = [McpExposure::Auto, McpExposure::Direct, McpExposure::Hidden];

/// `MCP_HIDDEN_TOOLS_LIMITS`.
pub const MCP_HIDDEN_TOOLS_LIMITS: HiddenToolsLimits = HiddenToolsLimits { count: 512, name_chars: 256 };

/// Limits of the withheld tool names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HiddenToolsLimits {
    /// At most this many names.
    pub count: usize,
    /// Each name at most this many characters.
    pub name_chars: usize,
}

/// `McpExposure`: how a server's tools reach the model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpExposure {
    /// Behind codemode / tool_search when the turn has them, otherwise declared directly.
    #[default]
    Auto,
    /// Always declared directly, even in codemode turns.
    Direct,
    /// Offered to no model surface.
    Hidden,
}

impl McpExposure {
    /// The persisted name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Direct => "direct",
            Self::Hidden => "hidden",
        }
    }
}

/// `validToolName`: a non-empty name of bounded length without control characters.
pub fn is_valid_hidden_tool_name(value: &str) -> bool {
    let units = value.encode_utf16().count();
    units > 0
        && units <= MCP_HIDDEN_TOOLS_LIMITS.name_chars
        && !value.chars().any(|ch| (ch as u32) < 32 || (ch as u32) == 127)
}

/// `validateMcpExposureFields`: throws on an unknown exposure or a malformed hidden-tool list.
pub fn validate_mcp_exposure_fields(
    exposure: Option<McpExposure>,
    hidden_tools: Option<&[String]>,
) -> Result<(), String> {
    let _ = exposure;
    let Some(list) = hidden_tools else { return Ok(()) };
    if list.len() > MCP_HIDDEN_TOOLS_LIMITS.count || !list.iter().all(|name| is_valid_hidden_tool_name(name)) {
        return Err(format!(
            "Hidden MCP tools must be at most {} tool names of 1–{} characters.",
            MCP_HIDDEN_TOOLS_LIMITS.count, MCP_HIDDEN_TOOLS_LIMITS.name_chars
        ));
    }
    let unique: std::collections::BTreeSet<&String> = list.iter().collect();
    if unique.len() != list.len() {
        return Err("Hidden MCP tools must not repeat a tool name.".to_owned());
    }
    Ok(())
}

/// `normalizeMcpExposureFields`: `auto` and an empty list are the defaults and are omitted.
pub fn normalize_mcp_exposure_fields(
    exposure: Option<McpExposure>,
    hidden_tools: Option<&[String]>,
) -> Result<(McpExposure, Vec<String>), String> {
    validate_mcp_exposure_fields(exposure, hidden_tools)?;
    Ok((exposure.unwrap_or(McpExposure::Auto), hidden_tools.map(<[String]>::to_vec).unwrap_or_default()))
}

/// `mcpServerExposure`.
pub fn mcp_server_exposure(exposure: Option<McpExposure>) -> McpExposure {
    exposure.unwrap_or(McpExposure::Auto)
}

/// `mcpAppToolVisibleToModel(tool._meta)` for one `tools/list` entry: an MCP App's app-only tools are
/// for the app, never the model.
pub fn mcp_tool_visible_to_model(tool: &Value) -> bool {
    let meta = tool.get("_meta").map(serde_json::Value::from);
    aiden_shared::mcp_apps::mcp_app_tool_visible_to_model(meta.as_ref())
}

/// `mcpServerOffersTools`: false when the server is switched off for the model.
pub fn mcp_server_offers_tools(exposure: Option<McpExposure>) -> bool {
    mcp_server_exposure(exposure) != McpExposure::Hidden
}

/// `isMcpToolHidden`.
pub fn is_mcp_tool_hidden(exposure: Option<McpExposure>, hidden_tools: &[String], tool_name: &str) -> bool {
    !mcp_server_offers_tools(exposure) || hidden_tools.iter().any(|name| name == tool_name)
}

/// `mcpToolsOfferedToModel`: the part of a server's remote inventory the model may be offered.
pub fn mcp_tools_offered_to_model(
    exposure: Option<McpExposure>,
    hidden_tools: &[String],
    tools: &[String],
) -> Vec<String> {
    if !mcp_server_offers_tools(exposure) {
        return Vec::new();
    }
    if hidden_tools.is_empty() {
        return tools.to_vec();
    }
    tools.iter().filter(|tool| !hidden_tools.iter().any(|name| name == *tool)).cloned().collect()
}

/// `McpServerExposurePlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerExposurePlan {
    /// The inventory entries to build agent tools for.
    pub tools: Vec<String>,
    /// Declare the server's tools even when codemode would defer them.
    pub always_declared: bool,
}

/// `planMcpServerExposure`: what of `inventory` the model may be offered, or `None` when the
/// server offers nothing at all. A server that lists no tools still offers its resources.
pub fn plan_mcp_server_exposure(
    exposure: Option<McpExposure>,
    hidden_tools: &[String],
    inventory: &[String],
) -> Option<McpServerExposurePlan> {
    let exposure = mcp_server_exposure(exposure);
    if exposure == McpExposure::Hidden {
        return None;
    }
    let tools = mcp_tools_offered_to_model(Some(exposure), hidden_tools, inventory);
    if !inventory.is_empty() && tools.is_empty() {
        return None;
    }
    Some(McpServerExposurePlan { tools, always_declared: exposure == McpExposure::Direct })
}

/// `markMcpToolExposure`: mark a built MCP tool codemode-callable, discoverable under its
/// server's namespace record, and always declared for a direct server.
pub fn mark_mcp_tool_exposure(
    mut tool: McpAgentTool,
    discovery: crate::identity::ToolDiscoveryMetadata,
    plan: &McpServerExposurePlan,
) -> McpAgentTool {
    tool.codemode = true;
    tool.discovery = Some(discovery);
    if plan.always_declared {
        tool.always_declared = true;
    }
    tool
}

/// `isPiCodemodeCallable` for MCP tools: the generated name is a script identifier.
pub fn is_mcp_codemode_callable(tool: &McpAgentTool) -> bool {
    crate::identity::is_codemode_identifier(&tool.name)
}

/// Split built MCP tools into the ones this turn declares and the ones codemode defers.
///
/// `main/services/pi-runtime-tool.ts:partitionPiCodemodeTools`: a tool is deferred only when
/// codemode is on, it is codemode-callable, discoverable, and not always declared.
pub fn partition_mcp_tools(tools: &[McpAgentTool], codemode: bool) -> (Vec<McpAgentTool>, Vec<McpAgentTool>) {
    let mut declared = Vec::new();
    let mut deferred = Vec::new();
    for tool in tools {
        let defer = codemode
            && tool.codemode
            && !tool.always_declared
            && tool.discovery.is_some()
            && is_mcp_codemode_callable(tool);
        if defer { deferred.push(tool.clone()) } else { declared.push(tool.clone()) }
    }
    (declared, deferred)
}
