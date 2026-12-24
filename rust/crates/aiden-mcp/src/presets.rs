//! `main/services/mcp-presets.ts`: the connector catalog's presets as first-class MCP servers.
//!
//! A user connects with an API key, a browser OAuth sign-in, or, for a server on this device, no
//! credential at all. A connector served by a Mac app (iMCP) runs the stdio command inside the
//! installed app's bundle, and nothing else.

use crate::catalog::{
    ConnectorCatalogEntry, ConnectorMacApp, McpPresetAuth, connector_catalog, normalize_connector_url,
};
use crate::server::{McpServer, McpTransport, is_mcp_loopback_host, validate_mcp_server_metadata};

/// `DEFAULT_MCP_OAUTH_CLIENT_NAME`.
pub const DEFAULT_MCP_OAUTH_CLIENT_NAME: &str = "Aiden Agent";

/// The host a Mac app preset is checked against (`McpPresetHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPresetHost {
    /// `darwin`, `linux`, …
    pub platform: String,
    /// The person's home directory.
    pub homedir: String,
}

impl McpPresetHost {
    /// The real host.
    pub fn current() -> Self {
        let platform = std::env::consts::OS.to_owned();
        let platform = if platform == "macos" { "darwin".to_owned() } else { platform };
        let homedir = aiden_core::EnvSnapshot::capture_all().get("HOME").unwrap_or_default().to_owned();
        Self { platform, homedir }
    }
}

/// `MCP_PRESETS`.
pub fn mcp_presets() -> Vec<ConnectorCatalogEntry> {
    connector_catalog()
}

/// Every command a Mac app preset may run: its server inside the app in /Applications, then in
/// ~/Applications. Nothing outside those bundles.
pub fn mac_app_server_commands(app: &ConnectorMacApp, homedir: &str) -> Vec<String> {
    [posix_join(&["/Applications", &app.bundle_name]), posix_join(&[homedir, "Applications", &app.bundle_name])]
        .into_iter()
        .map(|bundle| posix_join(&[&bundle, &app.server_path]))
        .collect()
}

/// `path.posix.join` for the fixed, absolute path segments used here.
fn posix_join(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if out.is_empty() || part.starts_with('/') {
            out.push_str(part);
        } else {
            if !out.ends_with('/') {
                out.push('/');
            }
            out.push_str(part);
        }
    }
    out
}

/// The one origin a preset's connection (and credential) may reach: the catalog's HTTPS origin,
/// or for a local preset its exact loopback HTTP origin.
pub fn preset_origin(preset: &ConnectorCatalogEntry) -> Result<String, String> {
    let url = preset.url.clone().ok_or_else(|| format!("{} has no server address.", preset.name))?;
    let parsed = url::Url::parse(&url).map_err(|_| format!("{url} is not a valid address."))?;
    if preset.local {
        if parsed.scheme() != "http" || parsed.host_str() != Some("127.0.0.1") {
            return Err(format!("{url} must be a loopback HTTP address."));
        }
        return Ok(parsed.origin().ascii_serialization());
    }
    if parsed.scheme() != "https" {
        return Err(format!("{url} must use HTTPS."));
    }
    Ok(parsed.origin().ascii_serialization())
}

/// `MCP_PRESET_ALLOWED_ORIGINS`.
pub fn mcp_preset_allowed_origins() -> std::collections::BTreeMap<String, String> {
    mcp_presets()
        .into_iter()
        .filter(|preset| preset.transport() == "http")
        .filter_map(|preset| preset_origin(&preset).ok().map(|origin| (preset.id.clone(), origin)))
        .collect()
}

/// `presetServerId`: deterministic server id for a preset.
pub fn preset_server_id(preset_id: &str) -> String {
    format!("preset-{preset_id}")
}

/// `presetSecretId`: keychain secret id holding a preset's API key.
pub fn preset_secret_id(server_id: &str) -> String {
    format!("mcp:{server_id}")
}

/// `getMcpPreset`.
pub fn get_mcp_preset(preset_id: &str) -> Option<ConnectorCatalogEntry> {
    mcp_presets().into_iter().find(|preset| preset.id == preset_id)
}

/// `getMcpPresetForServerId`.
pub fn get_mcp_preset_for_server_id(server_id: &str) -> Option<ConnectorCatalogEntry> {
    mcp_presets().into_iter().find(|preset| preset_server_id(&preset.id) == server_id)
}

/// `mcpOAuthClientNameForServer`: DCR `client_name` for this server.
pub fn mcp_oauth_client_name_for_server(_server: &McpServer) -> &'static str {
    DEFAULT_MCP_OAUTH_CLIENT_NAME
}

fn assert_mac_app_preset_server(
    server: &McpServer,
    preset: &ConnectorCatalogEntry,
    host: &McpPresetHost,
) -> Result<(), String> {
    let app = preset.mac_app.as_ref().ok_or_else(|| "This MCP preset has an invalid identity.".to_owned())?;
    if host.platform != "darwin" {
        return Err(format!("{} works only on a Mac.", preset.name));
    }
    if server.transport != McpTransport::Stdio || server.url.is_some() || server.oauth || !server.headers.is_empty() {
        return Err(format!("{} must run its own app on this Mac.", preset.name));
    }
    if !server.args.is_empty() || !server.env.is_empty() {
        return Err(format!("{} takes no arguments or environment.", preset.name));
    }
    let command = server.command.clone().unwrap_or_default();
    if command.is_empty() || !mac_app_server_commands(app, &host.homedir).contains(&command) {
        return Err(format!(
            "{} only runs the server inside {} in your Applications folder.",
            preset.name, app.bundle_name
        ));
    }
    Ok(())
}

/// Validate the renderer-authored identity and endpoint before main resolves a preset credential
/// or connects (`assertMcpPresetServer`). A preset never leaves its catalog origin, and a Mac app
/// preset never runs anything but its app's own server.
pub fn assert_mcp_preset_server(
    server: &McpServer,
    host: &McpPresetHost,
) -> Result<Option<ConnectorCatalogEntry>, String> {
    validate_mcp_server_metadata(server)?;
    let id_preset = get_mcp_preset_for_server_id(&server.id);
    let declared_preset = server.preset_id.as_deref().and_then(get_mcp_preset);
    if id_preset.is_none() && server.preset_id.is_none() {
        return Ok(None);
    }
    if server.auth_provider.is_some()
        || server.auth_server_metadata_url.is_some()
        || server.oauth_client_id.is_some()
        || server.oauth_client_secret.is_some()
    {
        return Err("OAuth overrides require a custom MCP server.".to_owned());
    }
    let id_preset = id_preset.ok_or_else(|| "This MCP preset has an invalid identity.".to_owned())?;
    let declared_preset = declared_preset.ok_or_else(|| "This MCP preset has an invalid identity.".to_owned())?;
    if id_preset.id != declared_preset.id {
        return Err("This MCP preset has an invalid identity.".to_owned());
    }
    if let Some(unavailable) = &declared_preset.availability {
        return Err(unavailable.reason.clone());
    }
    if declared_preset.transport() == "stdio" {
        assert_mac_app_preset_server(server, &declared_preset, host)?;
        return Ok(Some(declared_preset));
    }
    if server.transport != McpTransport::Http || server.url.is_none() {
        return Err(format!("{} must use its own HTTP connection.", declared_preset.name));
    }
    let wants_oauth = declared_preset.auth == McpPresetAuth::OAuth;
    if wants_oauth != server.oauth {
        return Err(format!("{} has an invalid authentication mode.", declared_preset.name));
    }
    if declared_preset.auth == McpPresetAuth::None && !server.headers.is_empty() {
        return Err(format!("{} does not take headers.", declared_preset.name));
    }

    let url = url::Url::parse(server.url.as_deref().unwrap_or_default())
        .map_err(|_| format!("{} needs a valid server address.", declared_preset.name))?;
    if declared_preset.self_hosted.is_some() {
        let allowed_protocol =
            url.scheme() == "https" || (url.scheme() == "http" && url.host_str().is_some_and(is_mcp_loopback_host));
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() || !allowed_protocol {
            return Err(format!(
                "{} needs an HTTPS server address (or HTTP on localhost), without credentials or a fragment.",
                declared_preset.name
            ));
        }
        return Ok(Some(declared_preset));
    }
    let allowed = preset_origin(&declared_preset)?;
    if !url.username().is_empty() || url.password().is_some() || url.origin().ascii_serialization() != allowed {
        return Err(if declared_preset.local {
            format!("{} only connects to {allowed} on this device.", declared_preset.name)
        } else {
            format!("{} credentials can only be sent to its official secure server.", declared_preset.name)
        });
    }
    Ok(Some(declared_preset))
}

/// Build the `McpServer` record for a preset connection (`serverFromPreset`).
pub fn server_from_preset(
    preset: &ConnectorCatalogEntry,
    location: Option<&str>,
    host: &McpPresetHost,
) -> Result<McpServer, String> {
    let trimmed = location.map(str::trim).unwrap_or_default();
    let server = if preset.transport() == "stdio" {
        McpServer {
            id: preset_server_id(&preset.id),
            name: preset.name.clone(),
            preset_id: Some(preset.id.clone()),
            enabled: true,
            transport: McpTransport::Stdio,
            command: Some(trimmed.to_owned()),
            ..McpServer::default()
        }
    } else {
        let resolved_url = if trimmed.is_empty() {
            preset.url.clone().unwrap_or_default()
        } else if let Some(self_hosted) = &preset.self_hosted {
            normalize_connector_url(trimmed, self_hosted.default_path.as_deref())
        } else {
            trimmed.to_owned()
        };
        McpServer {
            id: preset_server_id(&preset.id),
            name: preset.name.clone(),
            preset_id: Some(preset.id.clone()),
            enabled: true,
            transport: McpTransport::Http,
            url: Some(resolved_url),
            oauth: preset.auth == McpPresetAuth::OAuth,
            ..McpServer::default()
        }
    };
    assert_mcp_preset_server(&server, host)?;
    Ok(server)
}
