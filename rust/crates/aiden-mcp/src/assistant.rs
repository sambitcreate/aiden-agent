//! `main/services/assistant/mcp-tool.ts`: the Assistant's metadata-only `list_mcp_servers` tool.
//! No credentials or tools cross this boundary.

use aiden_json::{Object, Value};

use crate::exposure::mcp_server_offers_tools;
use crate::server::McpServer;

/// `ASSISTANT_MCP_SERVERS_TOOL_NAME`.
pub const ASSISTANT_MCP_SERVERS_TOOL_NAME: &str = "list_mcp_servers";
/// `ASSISTANT_AUTOMATION_MCP_SERVER_LIMIT`.
pub const ASSISTANT_AUTOMATION_MCP_SERVER_LIMIT: usize = 16;
/// `ASSISTANT_AUTOMATION_MCP_SERVER_ID_LIMIT`.
pub const ASSISTANT_AUTOMATION_MCP_SERVER_ID_LIMIT: usize = 160;
/// `ASSISTANT_AUTOMATION_MCP_SERVER_NAME_LIMIT`.
pub const ASSISTANT_AUTOMATION_MCP_SERVER_NAME_LIMIT: usize = 120;

const MCP_SERVER_FIELD_INSTRUCTION: &str = "Use exact server ids only in schedule_task.mcpServerIds or edit_automation.mcpServerIds. Never put an MCP server id in workspaceId.";
const NO_MCP_SERVER_INSTRUCTION: &str = "No MCP server is enabled. Do not create or add external-service access. Tell the user to connect a server in Settings → Skills & Connectors → Connectors.";
const TRUNCATED_MCP_SERVER_INSTRUCTION: &str = "Only part of the enabled MCP server inventory is shown. Use only an exact shown server id. Do not infer or select an omitted server; ask the user to narrow the enabled server set.";
const INVALID_MCP_IDENTITY_INSTRUCTION: &str = "One or more enabled MCP servers have identities that cannot be shown safely. Use only exact shown server ids and ask the user to repair the omitted server names or IDs in Settings → Skills & Connectors → Connectors.";

fn has_unsafe_identity_character(value: &str) -> bool {
    value.chars().any(|character| {
        let code = character as u32;
        code <= 0x1f
            || (0x7f..=0x9f).contains(&code)
            || (0x202a..=0x202e).contains(&code)
            || (0x2066..=0x2069).contains(&code)
    })
}

fn safe_identity(value: &str, limit: usize) -> Option<String> {
    let normalized = value.trim();
    (!normalized.is_empty() && normalized.encode_utf16().count() <= limit && !has_unsafe_identity_character(normalized))
        .then(|| normalized.to_owned())
}

/// One shown server identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantMcpServerIdentity {
    /// Exact server id.
    pub id: String,
    /// Display name.
    pub name: String,
}

/// `AssistantMcpServerInventory`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssistantMcpServerInventory {
    /// The shown identities.
    pub servers: Vec<AssistantMcpServerIdentity>,
    /// Every enabled server, shown or not.
    pub total_enabled_servers: usize,
    /// Enabled servers whose identity could not be shown.
    pub omitted_invalid_identities: usize,
    /// Whether the list was cut at the limit.
    pub truncated: bool,
}

/// The workspace a turn runs in, as its connectors are chosen. The default is no workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpWorkspace {
    /// Its id.
    pub id: Option<String>,
    /// The connectors it switched off (`disabledMcpServerIds`).
    pub disabled: Vec<String>,
}

impl McpWorkspace {
    /// The workspace `id` with its stored record, if one could be read.
    pub fn of_record(id: Option<&str>, record: Option<&Object>) -> Self {
        let disabled = record.and_then(|record| record.get("disabledMcpServerIds")).and_then(Value::as_array);
        Self {
            id: id.map(str::to_owned),
            disabled: disabled.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        }
    }

    /// Whether a turn here may use `server`: not switched off, and not kept for other workspaces.
    pub fn offers(&self, server: &McpServer) -> bool {
        !self.disabled.contains(&server.id) && server.allows_workspace(self.id.as_deref())
    }
}

/// `withoutWorkspaceDisabledMcpServers`: the servers a turn in `workspace` may use, in order. With no
/// workspace, a server kept for some workspaces is left out.
pub fn without_workspace_disabled_mcp_servers(
    mut servers: Vec<McpServer>,
    workspace: Option<&McpWorkspace>,
) -> Vec<McpServer> {
    let none = McpWorkspace::default();
    let workspace = workspace.unwrap_or(&none);
    servers.retain(|server| workspace.offers(server));
    servers
}

/// `assistantMcpServerInventory`.
pub fn assistant_mcp_server_inventory(configured: &[McpServer]) -> AssistantMcpServerInventory {
    // Servers switched off for the model or kept for some workspaces are not offered to automations.
    let enabled: Vec<&McpServer> = configured
        .iter()
        .filter(|server| {
            server.enabled && mcp_server_offers_tools(Some(server.exposure)) && !server.is_workspace_only()
        })
        .collect();
    let safe: Vec<AssistantMcpServerIdentity> = enabled
        .iter()
        .filter_map(|server| {
            let id = safe_identity(&server.id, ASSISTANT_AUTOMATION_MCP_SERVER_ID_LIMIT)?;
            let name = safe_identity(&server.name, ASSISTANT_AUTOMATION_MCP_SERVER_NAME_LIMIT)?;
            Some(AssistantMcpServerIdentity { id, name })
        })
        .collect();
    AssistantMcpServerInventory {
        servers: safe.iter().take(ASSISTANT_AUTOMATION_MCP_SERVER_LIMIT).cloned().collect(),
        total_enabled_servers: enabled.len(),
        omitted_invalid_identities: enabled.len() - safe.len(),
        truncated: safe.len() > ASSISTANT_AUTOMATION_MCP_SERVER_LIMIT,
    }
}

/// The status and instruction the tool returns next to the inventory.
pub fn assistant_mcp_server_status(inventory: &AssistantMcpServerInventory) -> (&'static str, &'static str) {
    if inventory.omitted_invalid_identities > 0 {
        ("enabled_servers_invalid_identities_omitted", INVALID_MCP_IDENTITY_INSTRUCTION)
    } else if inventory.truncated {
        ("enabled_servers_truncated", TRUNCATED_MCP_SERVER_INSTRUCTION)
    } else if !inventory.servers.is_empty() {
        ("enabled_servers_available", MCP_SERVER_FIELD_INSTRUCTION)
    } else {
        ("no_enabled_servers", NO_MCP_SERVER_INSTRUCTION)
    }
}

/// `createAssistantMcpServerTool`'s `execute`: the JSON text block the Assistant reads.
pub fn assistant_mcp_server_inventory_json(configured: &[McpServer], workspace: Option<&McpWorkspace>) -> Value {
    let inventory =
        assistant_mcp_server_inventory(&without_workspace_disabled_mcp_servers(configured.to_vec(), workspace));
    let (status, instruction) = assistant_mcp_server_status(&inventory);
    let mut object = Object::new();
    object.insert(
        "servers".to_owned(),
        Value::Array(
            inventory
                .servers
                .iter()
                .map(|server| {
                    let mut entry = Object::new();
                    entry.insert("id".to_owned(), Value::from(server.id.as_str()));
                    entry.insert("name".to_owned(), Value::from(server.name.as_str()));
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    object.insert("totalEnabledServers".to_owned(), Value::Number(inventory.total_enabled_servers as f64));
    object.insert("omittedInvalidIdentities".to_owned(), Value::Number(inventory.omitted_invalid_identities as f64));
    object.insert("truncated".to_owned(), Value::Bool(inventory.truncated));
    object.insert("status".to_owned(), Value::from(status));
    object.insert("instruction".to_owned(), Value::from(instruction));
    Value::Object(object)
}
