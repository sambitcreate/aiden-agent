//! `main/services/mcp-connection-credentials.ts`: a configured MCP server record turned into the
//! connection-ready copy a transport is built from — local launch approval first, then (for a Mac
//! app connector) whether its app is open, then stored env and header values, then a preset's key.

use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};
use async_trait::async_trait;

use crate::approvals::mcp_stdio_approval_required;
use crate::catalog::McpPresetAuth;
use crate::mac_apps::{StdioLaunch, desktop_stdio_launch};
use crate::presets::{McpPresetHost, assert_mcp_preset_server};
use crate::secrets::{has_plaintext_mcp_fields, mcp_field_secret_markers};
use crate::server::{McpServer, McpTransport};

/// `mcpApiKeyHeaderValue`: the header value for a stored preset key.
pub fn mcp_api_key_header_value(key: &str, prefix: Option<&str>) -> String {
    let trimmed = key.trim();
    let Some(prefix) = prefix else { return trimmed.to_owned() };
    if trimmed.to_lowercase().starts_with(&prefix.to_lowercase()) {
        return trimmed.to_owned();
    }
    format!("{prefix}{trimmed}")
}

fn secret_map_hash(map: &std::collections::BTreeMap<String, String>) -> String {
    let mut object = Object::new();
    for (key, value) in map {
        object.insert(key.clone(), Value::from(value.as_str()));
    }
    sha256_hex(aiden_json::to_string(&Value::Object(object)).as_bytes())
}

/// `mcpCredentialConnectionSnapshot`: the connection identity stored credentials are bound to.
pub fn mcp_credential_connection_snapshot(server: &McpServer) -> Value {
    let mut object = Object::new();
    object.insert("id".to_owned(), Value::from(server.id.as_str()));
    object.insert("transport".to_owned(), Value::from(server.transport.as_str()));
    if let Some(url) = &server.url {
        object.insert("url".to_owned(), Value::from(url.as_str()));
    }
    if let Some(command) = &server.command {
        object.insert("command".to_owned(), Value::from(command.as_str()));
    }
    if !server.args.is_empty() {
        object
            .insert("args".to_owned(), Value::Array(server.args.iter().map(|arg| Value::from(arg.as_str())).collect()));
    }
    if !server.env.is_empty() {
        object.insert("envHash".to_owned(), Value::from(secret_map_hash(&server.env)));
    }
    if !server.headers.is_empty() {
        object.insert("headersHash".to_owned(), Value::from(secret_map_hash(&server.headers)));
    }
    if server.oauth {
        object.insert("oauth".to_owned(), Value::Bool(true));
    }
    if let Some(value) = &server.auth_server_metadata_url {
        object.insert("authServerMetadataUrl".to_owned(), Value::from(value.as_str()));
    }
    if let Some(value) = &server.oauth_client_id {
        object.insert("oauthClientId".to_owned(), Value::from(value.as_str()));
    }
    if let Some(value) = &server.oauth_client_secret {
        object.insert("oauthClientSecretHash".to_owned(), Value::from(sha256_hex(value.as_bytes())));
    }
    if let Some(value) = &server.auth_provider {
        object.insert("authProvider".to_owned(), Value::from(value.as_str()));
    }
    if let Some(value) = &server.preset_id {
        object.insert("presetId".to_owned(), Value::from(value.as_str()));
    }
    Value::Object(object)
}

/// `mcpPresetKeyBinding`: the connection identity a preset's API key is bound to, the
/// `mcpCredentialCleanupSnapshot`. It leaves out the env/header/client-secret hashes: how those
/// values are stored (plain text or a secure-storage marker) must not decide whether the key is
/// found.
pub fn mcp_preset_key_binding(server: &McpServer) -> String {
    let mut snapshot = mcp_credential_connection_snapshot(server);
    if let Value::Object(object) = &mut snapshot {
        for key in ["envHash", "headersHash", "oauthClientSecretHash"] {
            object.remove(key);
        }
    }
    aiden_json::to_string(&snapshot)
}

/// `McpConnectionCredentialDependencies`.
#[async_trait]
pub trait McpConnectionCredentialDependencies {
    /// Omitted only for a user-typed Settings draft, which runs because the person asked.
    async fn is_launch_approved(&self, server: &McpServer) -> bool;
    /// Whether a Mac app connector's app is running.
    async fn is_mac_app_open(&self, preset: &crate::catalog::ConnectorCatalogEntry) -> bool;
    /// The server with its stored env/header values resolved.
    async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String>;
    /// The preset key bound to `binding` (the configured record's credential snapshot).
    async fn preset_key(&self, server: &McpServer, binding: &str) -> Option<String>;
    /// Whether the renderer document that asked is still active.
    fn is_current(&self) -> bool;
    /// The message for a missing preset key.
    fn missing_key(&self, preset_name: &str) -> String;
    /// The host preset validation runs against (tests pass their own).
    fn host(&self) -> McpPresetHost {
        McpPresetHost::current()
    }
    /// Whether the launch-approval and sealed-environment checks apply. TS omits
    /// `isLaunchApproved` only for a user-typed Settings draft, which runs because the person asked
    /// and may carry the values they just typed.
    fn enforces_launch_approval(&self) -> bool {
        true
    }
}

/// `resolveMcpConnectionCredentials`.
pub async fn resolve_mcp_connection_credentials(
    configured: &McpServer,
    deps: &(dyn McpConnectionCredentialDependencies + Sync),
) -> Result<McpServer, String> {
    let host = deps.host();
    let assert_current = || {
        if deps.is_current() { Ok(()) } else { Err("The renderer document is no longer active.".to_owned()) }
    };
    assert_current()?;
    let preset = assert_mcp_preset_server(configured, &host)?;
    // A local command runs only once this exact launch was approved on this device.
    let enforces = deps.enforces_launch_approval();
    if enforces && configured.transport == McpTransport::Stdio && !deps.is_launch_approved(configured).await {
        let name = if configured.name.is_empty() { &configured.id } else { &configured.name };
        return Err(mcp_stdio_approval_required(name));
    }
    if enforces && configured.transport == McpTransport::Stdio && has_plaintext_mcp_fields(configured) {
        return Err("This connector’s environment must be saved in secure storage before it can run.".to_owned());
    }
    if let Some(preset) = &preset
        && preset.transport() == "stdio"
        && !deps.is_mac_app_open(preset).await
    {
        return Err(format!("{} isn’t open. Open {}, then try again.", preset.name, preset.name));
    }
    assert_current()?;
    // Env and header values live in the secrets store; config.json holds markers.
    let mut server = configured.clone();
    if !mcp_field_secret_markers(configured).is_empty() {
        server = deps.resolve_field_secrets(configured).await?;
        assert_current()?;
    }
    let Some(preset) = preset else { return Ok(server) };
    let McpPresetAuth::ApiKey { header_name, header_value_prefix, .. } = &preset.auth else {
        return Ok(server);
    };
    let key = deps.preset_key(configured, &mcp_preset_key_binding(configured)).await;
    assert_current()?;
    let Some(key) = key else { return Err(deps.missing_key(&preset.name)) };
    server.headers.insert(header_name.clone(), mcp_api_key_header_value(&key, header_value_prefix.as_deref()));
    Ok(server)
}

/// `desktopStdioLaunch` for a resolved record: app presets run through the trusted launcher.
pub fn launch_for_desktop(server: &McpServer, launcher: impl Fn() -> String) -> Result<StdioLaunch, String> {
    desktop_stdio_launch(server, launcher)
}
