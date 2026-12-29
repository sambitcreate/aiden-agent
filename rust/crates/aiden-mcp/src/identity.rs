//! `main/services/mcp-tool-identity.ts`: model-facing MCP tool names.
//!
//! A name is `<server>__<tool>` where every character outside `[A-Za-z0-9_]` becomes `_`, so the
//! name is also the identifier a codemode script calls. A stable hash suffix is added only when it
//! is needed: the name would exceed 64 characters, or two tools of one server sanitize to the same
//! name (then every tool in that group gets one). Two configured servers whose prefixes collide
//! each get a short hash of their id.

use std::collections::{BTreeMap, BTreeSet};

use aiden_fs::sha256::sha256_hex;
use indexmap::IndexMap;

/// `MCP_AGENT_TOOL_NAME_LIMIT`.
pub const MCP_AGENT_TOOL_NAME_LIMIT: usize = 64;
const SERVER_PREFIX_LIMIT: usize = 24;

/// `McpToolNamingServer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolNamingServer {
    /// Configured server id.
    pub id: String,
    /// Configured display name.
    pub name: String,
}

impl McpToolNamingServer {
    /// A configured server.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into() }
    }
}

/// Host-owned identity of a built MCP tool: the server id and the raw remote tool name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAgentToolIdentity {
    /// Configured server id.
    pub server_id: String,
    /// Raw remote tool name.
    pub tool_name: String,
}

/// The authority-relevant projection of one `tools/list` entry (a superset of the identity).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpAgentToolDescriptor {
    /// Raw remote tool name.
    pub name: String,
    /// Remote description.
    pub description: Option<String>,
    /// Remote input schema.
    pub input_schema: Option<aiden_json::Value>,
    /// Remote output schema.
    pub output_schema: Option<aiden_json::Value>,
    /// Remote annotations.
    pub annotations: Option<aiden_json::Value>,
    /// Remote execution requirements.
    pub execution: Option<aiden_json::Value>,
}

/// Host-owned namespace identity (`PiToolDiscoveryMetadata`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDiscoveryMetadata {
    /// Namespace key (e.g. `mcp:linear`).
    pub namespace: String,
    /// Human label.
    pub label: String,
    /// Short handle accepted in place of `namespace`.
    pub alias: Option<String>,
    /// Server description.
    pub description: Option<String>,
    /// Server initialize instructions.
    pub instructions: Option<String>,
}

/// A built agent tool with the host-owned facts MCP modules attach to it.
///
/// The TS tool objects carry hidden symbols (`markMcpAgentTool`, `tagMcpAgentTool`) and plain
/// fields (`codemode`, `alwaysDeclared`, `discovery`); this is the same shape, and a clone keeps
/// every field, like an object spread.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpAgentTool {
    /// Model-facing tool name.
    pub name: String,
    /// `<server>/<tool>` presentation label.
    pub label: Option<String>,
    /// Model-facing description.
    pub description: String,
    /// Real MCP identity, when this is an MCP tool.
    pub identity: Option<McpAgentToolIdentity>,
    /// The exact `tools/list` entry this tool was built from.
    pub descriptor: Option<McpAgentToolDescriptor>,
    /// Callable from codemode scripts.
    pub codemode: bool,
    /// Declared even in codemode turns.
    pub always_declared: bool,
    /// Discovery metadata (namespace, label, alias, instructions).
    pub discovery: Option<ToolDiscoveryMetadata>,
}

impl McpAgentTool {
    /// A plain host tool (never discoverable or codemode-callable).
    pub fn host(name: impl Into<String>) -> Self {
        let name = name.into();
        Self { label: Some(name.clone()), description: name.clone(), name, ..Self::default() }
    }
}

fn digest(value: &str, length: usize) -> String {
    sha256_hex(value.as_bytes())[..length].to_owned()
}

fn identifier_part(value: &str) -> String {
    value.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '_' { ch } else { '_' }).collect()
}

fn collapse_underscores(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut previous = false;
    for ch in value.chars() {
        if ch == '_' {
            if !previous {
                out.push('_');
            }
            previous = true;
        } else {
            out.push(ch);
            previous = false;
        }
    }
    out
}

/// The readable server prefix before any collision suffix.
fn server_base(server: &McpToolNamingServer) -> String {
    let trimmed = server.name.trim();
    let source = if trimmed.is_empty() { server.id.as_str() } else { trimmed };
    let mut base = collapse_underscores(&identifier_part(&source.to_lowercase()));
    base = base.trim_matches('_').to_owned();
    if base.is_empty() {
        base = "mcp".to_owned();
    }
    // Script identifiers cannot start with a digit.
    if base.starts_with(|ch: char| ch.is_ascii_digit()) {
        base = format!("mcp_{base}");
    }
    let limited: String = base.chars().take(SERVER_PREFIX_LIMIT).collect();
    limited.trim_end_matches('_').to_owned()
}

/// `mcpServerToolPrefix`: the tool-name prefix for `server`, disambiguated against every
/// configured server. A prefix never contains `__` and never ends in `_`.
pub fn mcp_server_tool_prefix(server: &McpToolNamingServer, configured: &[McpToolNamingServer]) -> String {
    let base = server_base(server);
    let mut ids = BTreeSet::new();
    ids.insert(server.id.clone());
    for peer in configured {
        if server_base(peer) == base {
            ids.insert(peer.id.clone());
        }
    }
    if ids.len() > 1 { format!("{base}_{}", digest(&server.id, 6)) } else { base }
}

/// `mcpAgentToolNames`: model-facing names for one server's whole inventory, keyed by raw tool
/// name. Order-independent: the same configured servers and inventory always produce the same map.
pub fn mcp_agent_tool_names(
    server: &McpToolNamingServer,
    configured: &[McpToolNamingServer],
    inventory: &[String],
) -> IndexMap<String, String> {
    let prefix = mcp_server_tool_prefix(server, configured);
    let mut readable: IndexMap<String, String> = IndexMap::new();
    let mut groups: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for tool in inventory {
        if !seen.insert(tool.as_str()) {
            continue;
        }
        let part = identifier_part(tool);
        let part = if part.is_empty() { "tool".to_owned() } else { part };
        let name = format!("{prefix}__{part}");
        *groups.entry(name.clone()).or_default() += 1;
        readable.insert(tool.clone(), name);
    }
    let mut names = IndexMap::new();
    for (tool, name) in readable {
        if name.chars().count() <= MCP_AGENT_TOOL_NAME_LIMIT && groups.get(&name) == Some(&1) {
            names.insert(tool, name);
            continue;
        }
        let suffix = format!("_{}", digest(&format!("{}\0{tool}", server.id), 8));
        let keep = MCP_AGENT_TOOL_NAME_LIMIT - suffix.chars().count();
        let head: String = name.chars().take(keep).collect();
        names.insert(tool, format!("{head}{suffix}"));
    }
    names
}

/// `mcpAgentToolName`: the model-facing name of one tool; `inventory` is the server's full list.
pub fn mcp_agent_tool_name(
    server: &McpToolNamingServer,
    tool_name: &str,
    configured: &[McpToolNamingServer],
    inventory: &[String],
) -> String {
    let mut inventory = inventory.to_vec();
    if !inventory.iter().any(|entry| entry == tool_name) {
        inventory.push(tool_name.to_owned());
    }
    mcp_agent_tool_names(server, configured, &inventory).get(tool_name).cloned().unwrap_or_default()
}

/// `mcpScopedAgentToolName`: a name for lanes that see only part of a server's inventory.
pub fn mcp_scoped_agent_tool_name(
    server: &McpToolNamingServer,
    tool_name: &str,
    configured: &[McpToolNamingServer],
) -> String {
    let prefix = mcp_server_tool_prefix(server, configured);
    let part = identifier_part(tool_name);
    let part = if part.is_empty() { "tool".to_owned() } else { part };
    let name = format!("{prefix}__{part}");
    if part == tool_name && !part.is_empty() && name.chars().count() <= MCP_AGENT_TOOL_NAME_LIMIT {
        return name;
    }
    let suffix = format!("_{}", digest(&format!("{}\0{tool_name}", server.id), 8));
    let keep = MCP_AGENT_TOOL_NAME_LIMIT - suffix.chars().count();
    let head: String = name.chars().take(keep).collect();
    format!("{head}{suffix}")
}

/// `hasMcpAgentToolNameShape`: a name with the shape of `<server>__<tool>`.
pub fn has_mcp_agent_tool_name_shape(name: &str) -> bool {
    name.contains("__")
}

/// `normalizeMcpNamespaceAlias`: fold case and treat any run of separators as one.
pub fn normalize_mcp_namespace_alias(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut previous_separator = true;
    for ch in value.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            previous_separator = false;
        } else if !previous_separator {
            out.push('_');
            previous_separator = true;
        }
    }
    out.trim_matches('_').to_owned()
}

/// `toCodemodeIdentifier(name) === name`: the name is already a valid script identifier.
pub fn is_codemode_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// `assertUniqueMcpAgentToolNames`.
pub fn assert_unique_mcp_agent_tool_names<'a>(tools: impl IntoIterator<Item = &'a McpAgentTool>) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for tool in tools {
        if !seen.insert(tool.name.clone()) {
            return Err(format!("MCP tool identity collision for \"{}\".", tool.name));
        }
    }
    Ok(())
}

/// `markMcpAgentTool`: tag a built MCP agent tool with its real identity.
pub fn mark_mcp_agent_tool(mut tool: McpAgentTool, identity: McpAgentToolIdentity) -> McpAgentTool {
    tool.identity = Some(identity);
    tool
}

/// `mcpAgentToolIdentity`: the identity of an MCP agent tool, or `None` for any other tool.
pub fn mcp_agent_tool_identity(tool: &McpAgentTool) -> Option<&McpAgentToolIdentity> {
    tool.identity.as_ref()
}

/// `tagMcpAgentTool`: attach the `tools/list` entry a tool was built from.
pub fn tag_mcp_agent_tool(mut tool: McpAgentTool, remote: McpAgentToolDescriptor) -> McpAgentTool {
    tool.descriptor = Some(remote);
    tool
}

/// `mcpAgentToolDescriptor`: the `tools/list` entry this agent tool was built from.
pub fn mcp_agent_tool_descriptor(tool: &McpAgentTool) -> Option<&McpAgentToolDescriptor> {
    tool.descriptor.as_ref()
}

/// `mcpRemoteToolDescriptor`: the authority-relevant projection of one `tools/list` entry, as the
/// server sent it.
pub fn mcp_remote_tool_descriptor(tool: &aiden_json::Value) -> McpAgentToolDescriptor {
    let text = |name: &str| tool.get(name).and_then(aiden_json::Value::as_str).map(str::to_owned);
    McpAgentToolDescriptor {
        name: text("name").unwrap_or_default(),
        description: text("description"),
        input_schema: tool.get("inputSchema").cloned(),
        output_schema: tool.get("outputSchema").cloned(),
        annotations: tool.get("annotations").cloned(),
        execution: tool.get("execution").cloned(),
    }
}

/// `mcpToolActivityLabel`: the `server/tool` label of the MCP tool with this generated name.
pub fn mcp_tool_activity_label<'a>(
    tools: impl IntoIterator<Item = &'a McpAgentTool>,
    tool_name: &str,
) -> Option<String> {
    tools
        .into_iter()
        .find(|tool| tool.name == tool_name && tool.identity.is_some())
        .and_then(|tool| tool.label.clone())
        .filter(|label| !label.is_empty())
}
