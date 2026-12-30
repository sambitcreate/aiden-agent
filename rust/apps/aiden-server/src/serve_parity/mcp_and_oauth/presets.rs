//! Which MCP presets the CLI offers, and why it refuses the others.

use aiden_mcp::catalog::McpPresetAuth;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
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

/// Refuses a preset the CLI cannot set up from its id alone. One that needs an API key would never
/// connect without it, and a key typed on the command line lands in shell history: the refusal holds
/// a server file to fill in for `aiden mcp add`.
///
/// # Errors
/// The reason, for the person to read.
pub(super) fn check_preset(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("Provide a server JSON file or preset id.".to_owned());
    }
    let preset = get_mcp_preset(id).ok_or("MCP preset not found.")?;
    if preset.transport() == "stdio" {
        return Err(format!("Set up {} in Settings → Skills & Connectors → Connectors in Aiden Agent.", preset.name));
    }
    let server = server_from_preset(&preset, None, &McpPresetHost::current())?;
    if let McpPresetAuth::ApiKey { header_name, key_label, header_value_prefix, .. } = &preset.auth {
        let mut template = serde_json::to_value(server.to_value()).map_err(|error| error.to_string())?;
        let key = format!("{}<key>", header_value_prefix.as_deref().unwrap_or_default());
        template["headers"] = json!({ header_name.as_str(): key });
        return Err(format!(
            "{}: {key_label} needed, and the CLI doesn't take keys on the command line. Save this in a file, \
             replace <key> with yours, and run `aiden mcp add <file>`: {template}",
            preset.name
        ));
    }
    Ok(())
}
