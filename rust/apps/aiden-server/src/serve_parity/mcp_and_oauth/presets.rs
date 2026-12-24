//! Which MCP presets the CLI offers.

use serde_json::{Value, json};

/// Returns whether `server` is a desktop-only Mac app connector (e.g. `imcp`).
pub fn is_mac_app_connector(server: &Value) -> bool {
    let preset_id = server.get("presetId").and_then(Value::as_str).unwrap_or("");
    let id = server.get("id").and_then(Value::as_str).unwrap_or("");
    if preset_id == "imcp" || id == "imcp" || id == "preset-imcp" {
        return true;
    }
    if let Some(preset) = aiden_mcp::presets::get_mcp_preset(preset_id)
        && preset.mac_app.is_some()
    {
        return true;
    }
    false
}

/// Returns CLI-eligible MCP presets from `aiden_mcp::presets::mcp_presets()` (HTTP-only, no Mac app connectors).
pub fn cli_mcp_presets() -> Vec<Value> {
    aiden_mcp::presets::mcp_presets()
        .into_iter()
        .filter(|p| p.mac_app.is_none() && p.transport() == "http")
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "transport": p.transport(),
                "url": p.url,
                "description": p.tagline,
            })
        })
        .collect()
}
