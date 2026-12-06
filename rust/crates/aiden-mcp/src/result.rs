//! `main/services/mcp-tool-result.ts` presentation: a bounded description that falls back to the
//! tool's title, a `server/tool` label from display names, and the tool's structured-content
//! schema when it declares one. (The bounded content projection is ported in `aiden-tools`.)

use aiden_json::Value;

/// `MAX_MCP_TOOL_DESCRIPTION_CHARS`.
pub const MAX_MCP_TOOL_DESCRIPTION_CHARS: usize = 1024;
const MAX_LABEL_PART_CHARS: usize = 64;

fn display_text(value: Option<&str>, limit: usize) -> Option<String> {
    let value = value?;
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = collapsed.trim();
    if text.is_empty() {
        return None;
    }
    let units = text.encode_utf16().count();
    if units > limit {
        let cut: String = text.chars().take(limit - 1).collect();
        Some(format!("{cut}…"))
    } else {
        Some(text.to_owned())
    }
}

/// `mcpAgentToolPresentation`.
#[derive(Debug, Clone, PartialEq)]
pub struct McpAgentToolPresentation {
    /// `<server>/<tool>` presentation label.
    pub label: String,
    /// Bounded model-facing description.
    pub description: String,
    /// The tool's structured-content schema, when it declares one.
    pub output_schema: Option<Value>,
}

fn is_record(value: Option<&Value>) -> bool {
    value.is_some_and(Value::is_object)
}

/// `mcpAgentToolPresentation(serverName, tool)`.
pub fn mcp_agent_tool_presentation(
    server_name: &str,
    tool_name: &str,
    title: Option<&str>,
    description: Option<&str>,
    output_schema: Option<&Value>,
) -> McpAgentToolPresentation {
    let title_text = display_text(title, MAX_MCP_TOOL_DESCRIPTION_CHARS);
    let raw = description
        .filter(|text| !text.trim().is_empty())
        .map(str::trim)
        .map(str::to_owned)
        .or_else(|| title_text.clone())
        .unwrap_or_else(|| tool_name.to_owned());
    let description = if raw.encode_utf16().count() > MAX_MCP_TOOL_DESCRIPTION_CHARS {
        let cut: String = raw.chars().take(MAX_MCP_TOOL_DESCRIPTION_CHARS - 1).collect();
        format!("{cut}…")
    } else {
        raw
    };
    let server = display_text(Some(server_name), MAX_LABEL_PART_CHARS).unwrap_or_else(|| "MCP".to_owned());
    let tool = display_text(title, MAX_LABEL_PART_CHARS)
        .or_else(|| display_text(Some(tool_name), MAX_LABEL_PART_CHARS))
        .unwrap_or_else(|| "tool".to_owned());
    McpAgentToolPresentation {
        label: format!("{server}/{tool}"),
        description,
        output_schema: output_schema.filter(|value| is_record(Some(value))).cloned(),
    }
}

/// `mcpAgentToolPresentation(serverName, tool)`: presentation of one raw `tools/list` entry,
/// including its `annotations.title` fallback.
pub fn mcp_agent_tool_presentation_for_tool(server_name: &str, tool: &Value) -> McpAgentToolPresentation {
    let title = tool
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| tool.get("annotations").and_then(|annotations| annotations.get("title")).and_then(Value::as_str));
    mcp_agent_tool_presentation(
        server_name,
        tool.get("name").and_then(Value::as_str).unwrap_or_default(),
        title,
        tool.get("description").and_then(Value::as_str),
        tool.get("outputSchema"),
    )
}
