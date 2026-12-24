//! `McpServer` (`main/services/types.ts:33-69`, `main/handlers/phase2-parse.ts:parseMcpServer`,
//! `main/services/portable-config-core.ts:isMcpServer`, `renderer/shared/mcp-oauth-config.ts`,
//! `renderer/shared/mcp-exposure.ts`): the persisted server record and its validation.

use std::collections::BTreeMap;

use aiden_json::{Object, Value};
use url::Url;

use crate::exposure::{
    MCP_EXPOSURES, MCP_HIDDEN_TOOLS_LIMITS, McpExposure, is_valid_hidden_tool_name, normalize_mcp_exposure_fields,
    validate_mcp_exposure_fields,
};

/// `MAX_CONFIG_ID_LENGTH`.
pub const MAX_CONFIG_ID_LENGTH: usize = 256;
/// `MAX_OAUTH_CLIENT_ID_CHARS`.
const MAX_OAUTH_CLIENT_ID_CHARS: usize = 256;
/// `MAX_OAUTH_CLIENT_SECRET_CHARS`.
const MAX_OAUTH_CLIENT_SECRET_CHARS: usize = 4096;
const MAX_ALLOWED_WORKSPACES: usize = 500;

/// `McpTransport`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpTransport {
    /// A local child process.
    #[default]
    Stdio,
    /// Streamable HTTP.
    Http,
}

impl McpTransport {
    /// The persisted name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// A configured MCP server (`McpServer`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpServer {
    /// Configured id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Transport.
    pub transport: McpTransport,
    /// stdio command.
    pub command: Option<String>,
    /// stdio arguments.
    pub args: Vec<String>,
    /// stdio environment.
    pub env: BTreeMap<String, String>,
    /// HTTP URL.
    pub url: Option<String>,
    /// HTTP headers.
    pub headers: BTreeMap<String, String>,
    /// OAuth sign-in enabled.
    pub oauth: bool,
    /// Explicit OAuth authority override.
    pub auth_server_metadata_url: Option<String>,
    /// Pre-registered OAuth client id.
    pub oauth_client_id: Option<String>,
    /// Pre-registered OAuth client secret.
    pub oauth_client_secret: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// Built-in provider auth.
    pub auth_provider: Option<String>,
    /// Connector preset id.
    pub preset_id: Option<String>,
    /// Switched on for the app.
    pub enabled: bool,
    /// Model exposure.
    pub exposure: McpExposure,
    /// Raw remote tool names withheld.
    pub hidden_tools: Vec<String>,
    /// When not empty, the only workspaces that may use this server: never another workspace, a chat
    /// without one, a Bot or an automation (`allowedWorkspaceIds`).
    pub allowed_workspace_ids: Vec<String>,
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(Value::Object(object)) = value {
        for (key, entry) in object {
            if let Some(text) = entry.as_str() {
                out.insert(key.clone(), text.to_owned());
            }
        }
    }
    out
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// `allowedWorkspaceIds` as stored. A value that names no workspace still restricts the server (to
/// none), so a damaged record never opens it to every workspace.
fn stored_workspace_ids(value: Option<&Value>) -> Vec<String> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(entries)) => {
            entries.iter().map(|entry| entry.as_str().unwrap_or_default().to_owned()).collect()
        }
        Some(_) => vec![String::new()],
    }
}

/// `allowedWorkspaceIds` of a record being saved: trimmed, unique and sorted.
fn parsed_workspace_ids(value: Option<&Value>) -> Vec<String> {
    let entries = value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let named = entries.iter().filter_map(Value::as_str).map(str::trim).filter(|entry| !entry.is_empty());
    let unique: std::collections::BTreeSet<String> = named.take(MAX_ALLOWED_WORKSPACES).map(str::to_owned).collect();
    unique.into_iter().collect()
}

impl McpServer {
    /// Whether only some workspaces may use this server.
    pub fn is_workspace_only(&self) -> bool {
        !self.allowed_workspace_ids.is_empty()
    }

    /// Whether `workspace_id` may use this server; a chat without a workspace never uses a restricted one.
    pub fn allows_workspace(&self, workspace_id: Option<&str>) -> bool {
        !self.is_workspace_only()
            || workspace_id.is_some_and(|id| self.allowed_workspace_ids.iter().any(|allowed| allowed == id))
    }

    /// A lenient read of the persisted record (`mcpServerFromValue`-like, no validation).
    pub fn from_value(value: &Value) -> Self {
        let transport = match value.get("transport").and_then(Value::as_str) {
            Some("http") => McpTransport::Http,
            _ => McpTransport::Stdio,
        };
        Self {
            id: value.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
            name: value.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
            transport,
            command: value.get("command").and_then(Value::as_str).map(str::to_owned),
            args: string_list(value.get("args")),
            env: string_map(value.get("env")),
            url: value.get("url").and_then(Value::as_str).map(str::to_owned),
            headers: string_map(value.get("headers")),
            oauth: value.get("oauth").and_then(Value::as_bool).unwrap_or(false),
            auth_server_metadata_url: value.get("authServerMetadataUrl").and_then(Value::as_str).map(str::to_owned),
            oauth_client_id: value.get("oauthClientId").and_then(Value::as_str).map(str::to_owned),
            oauth_client_secret: value.get("oauthClientSecret").and_then(Value::as_str).map(str::to_owned),
            description: value.get("description").and_then(Value::as_str).map(str::to_owned),
            auth_provider: value.get("authProvider").and_then(Value::as_str).map(str::to_owned),
            preset_id: value.get("presetId").and_then(Value::as_str).map(str::to_owned),
            enabled: value.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            exposure: value
                .get("exposure")
                .and_then(Value::as_str)
                .and_then(|text| MCP_EXPOSURES.iter().copied().find(|exposure| exposure.as_str() == text))
                .unwrap_or(McpExposure::Auto),
            hidden_tools: string_list(value.get("hiddenTools")),
            allowed_workspace_ids: stored_workspace_ids(value.get("allowedWorkspaceIds")),
        }
    }

    /// The persisted record (`toValue`), defaults omitted like the TS object.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("id".to_owned(), Value::from(self.id.as_str()));
        object.insert("name".to_owned(), Value::from(self.name.as_str()));
        object.insert("transport".to_owned(), Value::from(self.transport.as_str()));
        if let Some(value) = &self.command {
            object.insert("command".to_owned(), Value::from(value.as_str()));
        }
        if !self.args.is_empty() {
            object.insert("args".to_owned(), Value::Array(self.args.iter().map(|a| Value::from(a.as_str())).collect()));
        }
        if !self.env.is_empty() {
            let mut env = Object::new();
            for (key, value) in &self.env {
                env.insert(key.clone(), Value::from(value.as_str()));
            }
            object.insert("env".to_owned(), Value::Object(env));
        }
        if let Some(value) = &self.url {
            object.insert("url".to_owned(), Value::from(value.as_str()));
        }
        if !self.headers.is_empty() {
            let mut headers = Object::new();
            for (key, value) in &self.headers {
                headers.insert(key.clone(), Value::from(value.as_str()));
            }
            object.insert("headers".to_owned(), Value::Object(headers));
        }
        if self.oauth {
            object.insert("oauth".to_owned(), Value::Bool(true));
        }
        if let Some(value) = &self.auth_server_metadata_url {
            object.insert("authServerMetadataUrl".to_owned(), Value::from(value.as_str()));
        }
        if let Some(value) = &self.oauth_client_id {
            object.insert("oauthClientId".to_owned(), Value::from(value.as_str()));
        }
        if let Some(value) = &self.oauth_client_secret {
            object.insert("oauthClientSecret".to_owned(), Value::from(value.as_str()));
        }
        if let Some(value) = &self.description {
            object.insert("description".to_owned(), Value::from(value.as_str()));
        }
        if let Some(value) = &self.auth_provider {
            object.insert("authProvider".to_owned(), Value::from(value.as_str()));
        }
        if let Some(value) = &self.preset_id {
            object.insert("presetId".to_owned(), Value::from(value.as_str()));
        }
        object.insert("enabled".to_owned(), Value::Bool(self.enabled));
        // Defaults (`auto`, nothing hidden) are stored as absent fields.
        if self.exposure != McpExposure::Auto {
            object.insert("exposure".to_owned(), Value::from(self.exposure.as_str()));
        }
        if !self.hidden_tools.is_empty() {
            object.insert(
                "hiddenTools".to_owned(),
                Value::Array(self.hidden_tools.iter().map(|t| Value::from(t.as_str())).collect()),
            );
        }
        if self.is_workspace_only() {
            let ids = self.allowed_workspace_ids.iter().map(|id| Value::from(id.as_str())).collect();
            object.insert("allowedWorkspaceIds".to_owned(), Value::Array(ids));
        }
        Value::Object(object)
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

/// `isMcpLoopbackHost`.
pub fn is_mcp_loopback_host(host: &str) -> bool {
    is_loopback_host(host)
}

/// `isMcpLoopbackServiceUrl`.
pub fn is_mcp_loopback_service_url(value: Option<&str>) -> bool {
    let Some(value) = value else { return false };
    let Ok(url) = Url::parse(value) else { return false };
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(is_loopback_host)
}

fn has_control_characters(value: &str) -> bool {
    value.chars().any(|ch| (ch as u32) < 32 || (ch as u32) == 127)
}

fn ipv4_octets(host: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0_u8; 4];
    for (slot, part) in octets.iter_mut().zip(parts) {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    Some(octets)
}

fn is_disallowed_remote_ipv4([a, b, _, _]: [u8; 4]) -> bool {
    a == 127 || a == 0 || (a == 169 && b == 254) || a >= 224
}

/// `parseMcpIpv6Groups` (`renderer/shared/mcp-oauth-config.ts`).
fn parse_mcp_ipv6_groups(address: &str) -> Option<[u16; 8]> {
    let mut text = address.to_lowercase();
    if let Some(last_colon) = text.rfind(':')
        && text[last_colon + 1..].contains('.')
    {
        let [a, b, c, d] = ipv4_octets(&text[last_colon + 1..])?;
        let high = (u16::from(a) << 8) | u16::from(b);
        let low = (u16::from(c) << 8) | u16::from(d);
        text = format!("{}{high:x}:{low:x}", &text[..=last_colon]);
    }
    let halves: Vec<&str> = text.split("::").collect();
    if halves.len() > 2 {
        return None;
    }
    let parse_segment = |segment: &str| -> Option<Vec<u16>> {
        if segment.is_empty() {
            return Some(Vec::new());
        }
        segment
            .split(':')
            .map(|part| {
                (!part.is_empty() && part.len() <= 4 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .then(|| u16::from_str_radix(part, 16).ok())
                    .flatten()
            })
            .collect()
    };
    let groups = if halves.len() == 1 {
        parse_segment(halves[0])?
    } else {
        let left = parse_segment(halves[0])?;
        let right = parse_segment(halves[1])?;
        let missing = 8_usize.checked_sub(left.len() + right.len()).filter(|missing| *missing >= 1)?;
        let mut groups = left;
        groups.extend(std::iter::repeat_n(0, missing));
        groups.extend(right);
        groups
    };
    groups.try_into().ok()
}

/// `embeddedMcpIpv4Address`: IPv4-mapped, IPv4-compatible (not `::`/`::1`) and well-known NAT64.
pub(crate) fn embedded_mcp_ipv4_address(address: &str) -> Option<[u8; 4]> {
    let [g0, g1, g2, g3, g4, g5, high, low] = parse_mcp_ipv6_groups(address)?;
    let zero_prefix = g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0;
    let ipv4_compatible = zero_prefix && g5 == 0 && !(high == 0 && (low == 0 || low == 1));
    let ipv4_mapped = zero_prefix && g5 == 0xffff;
    let nat64_well_known = g0 == 0x0064 && g1 == 0xff9b && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0;
    if !ipv4_compatible && !ipv4_mapped && !nat64_well_known {
        return None;
    }
    let [h1, h2] = high.to_be_bytes();
    let [l1, l2] = low.to_be_bytes();
    Some([h1, h2, l1, l2])
}

/// `isDisallowedRemoteOAuthHost`: loopback, unspecified, link-local, multicast/reserved, scoped
/// IPv6 and `*.localhost` hosts are never a remote OAuth authority.
pub fn is_disallowed_remote_oauth_host(hostname: &str) -> bool {
    if let Some(bare) = hostname.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        let bare = bare.to_lowercase();
        if bare.contains('%') {
            return true;
        }
        if let Some(octets) = embedded_mcp_ipv4_address(&bare) {
            return is_disallowed_remote_ipv4(octets);
        }
        let Some([g0, g1, g2, g3, g4, g5, g6, g7]) = parse_mcp_ipv6_groups(&bare) else { return true };
        let zero_prefix = g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0;
        if zero_prefix && g4 == 0 && g5 == 0 && g6 == 0 && (g7 == 0 || g7 == 1) {
            return true;
        }
        if zero_prefix && g4 == 0xffff && g5 == 0 {
            return true;
        }
        if g0 == 0x0064 && g1 == 0xff9b && g2 == 0x0001 {
            return true;
        }
        if g0 == 0x0100 && g1 == 0 && g2 == 0 && g3 == 0 {
            return true;
        }
        if (g0 == 0x2001 && g1 == 0) || g0 == 0x2002 {
            return true;
        }
        return (g0 & 0xffc0) == 0xfe80 || (g0 & 0xff00) == 0xff00;
    }
    let normalized = hostname.trim_end_matches('.').to_lowercase();
    if normalized.is_empty() || normalized == "localhost" || normalized.ends_with(".localhost") {
        return true;
    }
    ipv4_octets(&normalized).is_some_and(is_disallowed_remote_ipv4)
}

/// `parseMcpOAuthMetadataUrl` for an explicit override (loopback HTTP allowed for a loopback service).
pub fn parse_mcp_oauth_metadata_url(value: &str, service_url: Option<&str>) -> Result<String, String> {
    let label = "OAuth metadata URL";
    if value.is_empty()
        || value.chars().count() > 2048
        || value.trim() != value
        || value.chars().any(|ch| (ch as u32) <= 32 || (ch as u32) == 127)
    {
        return Err(format!("{label} must be a URL of at most 2,048 characters."));
    }
    let url = Url::parse(value).map_err(|_| format!("{label} is invalid."))?;
    let allow_loopback =
        service_url.is_none_or(|service| service.trim().is_empty() || is_mcp_loopback_service_url(Some(service)));
    // WHATWG `url.hash` is empty for a bare `#`, so only a non-empty fragment is refused.
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some_and(|hash| !hash.is_empty()) {
        let loopback = if allow_loopback { " (or HTTP on loopback)" } else { "" };
        return Err(format!("{label} requires HTTPS{loopback}, without credentials or a fragment."));
    }
    if allow_loopback {
        if url.scheme() != "https" && !(url.scheme() == "http" && url.host_str().is_some_and(is_loopback_host)) {
            return Err(format!("{label} requires HTTPS (or HTTP on loopback), without credentials or a fragment."));
        }
        return Ok(url.to_string());
    }
    if url.scheme() != "https" || url.host_str().is_none_or(is_disallowed_remote_oauth_host) {
        return Err(format!("{label} requires a non-loopback HTTPS URL without credentials or a fragment."));
    }
    Ok(url.to_string())
}

/// `mcpOAuthMetadataUrlForServer`: the explicit OAuth authority override, if any.
pub fn mcp_oauth_metadata_url_for_server(server: &McpServer) -> Result<Option<String>, String> {
    let Some(value) = &server.auth_server_metadata_url else { return Ok(None) };
    if server.transport == McpTransport::Stdio || !server.oauth {
        return Err("OAuth metadata overrides require a remote server with OAuth sign-in enabled.".to_owned());
    }
    if server.preset_id.is_some() {
        return Err("OAuth metadata overrides require a custom MCP server.".to_owned());
    }
    parse_mcp_oauth_metadata_url(value, server.url.as_deref()).map(Some)
}

fn validate_mcp_oauth_client(server: &McpServer) -> Result<(), String> {
    if server.oauth_client_id.is_none() && server.oauth_client_secret.is_none() {
        return Ok(());
    }
    if server.transport == McpTransport::Stdio || !server.oauth || server.preset_id.is_some() {
        return Err("An OAuth client ID requires a custom remote server with OAuth sign-in enabled.".to_owned());
    }
    let id = server.oauth_client_id.as_deref().unwrap_or_default();
    if id.is_empty() || id.trim() != id || id.chars().count() > MAX_OAUTH_CLIENT_ID_CHARS || has_control_characters(id)
    {
        return Err(oauth_client_id_rule());
    }
    if let Some(secret) = &server.oauth_client_secret
        && (secret.is_empty()
            || secret.chars().count() > MAX_OAUTH_CLIENT_SECRET_CHARS
            || has_control_characters(secret))
    {
        return Err(oauth_client_secret_rule());
    }
    Ok(())
}

fn validate_mcp_exposure_raw(value: &Value) -> Result<(), String> {
    if value.get("exposure").is_some() {
        let known = value
            .get("exposure")
            .and_then(Value::as_str)
            .is_some_and(|text| MCP_EXPOSURES.iter().any(|entry| entry.as_str() == text));
        if !known {
            return Err("MCP exposure must be auto, direct or hidden.".to_owned());
        }
    }
    if value.get("hiddenTools").is_some() {
        let list = value.get("hiddenTools").and_then(Value::as_array);
        let names: Option<Vec<String>> = list.and_then(|entries| {
            entries.iter().map(|entry| entry.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>()
        });
        let Some(names) = names else {
            return Err(format!(
                "Hidden MCP tools must be at most {} tool names of 1–{} characters.",
                MCP_HIDDEN_TOOLS_LIMITS.count, MCP_HIDDEN_TOOLS_LIMITS.name_chars
            ));
        };
        validate_mcp_exposure_fields(None, Some(&names))?;
    }
    Ok(())
}

/// `validateMcpServerMetadata`.
pub fn validate_mcp_server_metadata(server: &McpServer) -> Result<(), String> {
    mcp_oauth_metadata_url_for_server(server)?;
    validate_mcp_exposure_fields(Some(server.exposure), Some(&server.hidden_tools))?;
    if let Some(provider) = &server.auth_provider {
        let charset_ok = provider.chars().enumerate().all(|(index, ch)| {
            (ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-')
                && !(index == 0 && !(ch.is_ascii_lowercase() || ch.is_ascii_digit()))
        }) && provider.chars().count() <= 128;
        if !charset_ok {
            return Err(AUTH_PROVIDER_RULE.to_owned());
        }
        if server.transport != McpTransport::Http
            || server.oauth
            || server.preset_id.is_some()
            || server.auth_server_metadata_url.is_some()
            || server.oauth_client_id.is_some()
            || server.oauth_client_secret.is_some()
            || !server.headers.is_empty()
        {
            return Err(
                "Provider authentication requires a custom HTTP server without OAuth or configured headers.".to_owned()
            );
        }
        let Some(url) = &server.url else {
            return Err("Provider authentication requires an HTTPS MCP URL.".to_owned());
        };
        let parsed = Url::parse(url).map_err(|_| "Provider authentication requires an HTTPS MCP URL.".to_owned())?;
        if parsed.scheme() != "https" {
            return Err("Provider authentication requires an HTTPS MCP URL.".to_owned());
        }
    }
    if let Some(description) = &server.description
        && (description.chars().count() > 1024 || description.contains('\0'))
    {
        return Err(DESCRIPTION_RULE.to_owned());
    }
    validate_mcp_oauth_client(server)
}

/// `asString`.
fn non_empty_string<'v>(value: Option<&'v Value>, name: &str) -> Result<&'v str, String> {
    aiden_json::guards::as_string(value, name).map_err(|error| error.to_string())
}

/// A typed [`McpServer`] drops a field of the wrong type, so a draft's optional metadata is checked
/// before it is read: a mistyped value is refused, never saved as if it had been left out.
fn validate_mcp_metadata_types(value: &Value) -> Result<(), String> {
    let mistyped = |key: &str| value.get(key).is_some_and(|field| field.as_str().is_none());
    if mistyped("authServerMetadataUrl") {
        return Err("OAuth metadata URL must be a URL of at most 2,048 characters.".to_owned());
    }
    if mistyped("oauthClientId") {
        return Err(oauth_client_id_rule());
    }
    if mistyped("oauthClientSecret") {
        return Err(oauth_client_secret_rule());
    }
    if mistyped("authProvider") {
        return Err(AUTH_PROVIDER_RULE.to_owned());
    }
    if mistyped("description") {
        return Err(DESCRIPTION_RULE.to_owned());
    }
    Ok(())
}

const AUTH_PROVIDER_RULE: &str = "Select a valid built-in provider for MCP authentication.";
const DESCRIPTION_RULE: &str = "MCP description must contain at most 1,024 characters.";

fn oauth_client_id_rule() -> String {
    format!(
        "OAuth client ID must contain 1–{MAX_OAUTH_CLIENT_ID_CHARS} characters without surrounding spaces or control characters."
    )
}

fn oauth_client_secret_rule() -> String {
    format!("OAuth client secret must contain 1–{MAX_OAUTH_CLIENT_SECRET_CHARS} characters without control characters.")
}

fn bounded_id(value: Option<&Value>) -> Result<String, String> {
    let id = non_empty_string(value, "id")?;
    if id.trim().is_empty() {
        return Err("Expected non-empty string for \"id\".".to_owned());
    }
    if id.chars().count() > MAX_CONFIG_ID_LENGTH {
        return Err(format!("Expected \"id\" to be at most {MAX_CONFIG_ID_LENGTH} characters."));
    }
    Ok(id.to_owned())
}

/// `parseMcpServer`: validate one saved server record into its normalized shape.
pub fn parse_mcp_server(value: &Value) -> Result<McpServer, String> {
    if !value.is_object() {
        return Err("Invalid MCP server payload.".to_owned());
    }
    if value.get("transport").and_then(Value::as_str) == Some("sse") {
        return Err(
            "Legacy SSE MCP servers are no longer supported. Use the server's Streamable HTTP URL instead.".to_owned()
        );
    }
    let transport = if value.get("transport").and_then(Value::as_str) == Some("http") {
        McpTransport::Http
    } else {
        McpTransport::Stdio
    };
    validate_mcp_metadata_types(value)?;
    validate_mcp_exposure_raw(value)?;
    let id = bounded_id(value.get("id"))?;
    let name = non_empty_string(value.get("name"), "name")?;
    let hidden_tools = value
        .get("hiddenTools")
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>());
    let exposure = value
        .get("exposure")
        .and_then(Value::as_str)
        .and_then(|text| MCP_EXPOSURES.iter().copied().find(|exposure| exposure.as_str() == text));
    let (exposure, hidden_tools) = normalize_mcp_exposure_fields(exposure, hidden_tools.as_deref())?;
    let mut server = McpServer {
        id,
        name: name.to_owned(),
        transport,
        command: value.get("command").and_then(Value::as_str).map(str::to_owned),
        args: string_list(value.get("args")),
        env: string_map(value.get("env")),
        url: value.get("url").and_then(Value::as_str).map(str::to_owned),
        headers: string_map(value.get("headers")),
        oauth: value.get("oauth").and_then(Value::as_bool).unwrap_or(false),
        auth_server_metadata_url: value.get("authServerMetadataUrl").and_then(Value::as_str).map(str::to_owned),
        oauth_client_id: value.get("oauthClientId").and_then(Value::as_str).map(str::to_owned),
        oauth_client_secret: value.get("oauthClientSecret").and_then(Value::as_str).map(str::to_owned),
        description: value.get("description").and_then(Value::as_str).map(|text| text.trim().to_owned()),
        auth_provider: value.get("authProvider").and_then(Value::as_str).map(str::to_owned),
        preset_id: value.get("presetId").and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned),
        enabled: value.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        exposure,
        hidden_tools,
        allowed_workspace_ids: parsed_workspace_ids(value.get("allowedWorkspaceIds")),
    };
    validate_mcp_server_metadata(&server)?;
    // Saved in its normalized form, as `URL.href` gives it.
    server.auth_server_metadata_url = mcp_oauth_metadata_url_for_server(&server)?;
    Ok(server)
}

/// `isMcpServer`: whether a stored value is a configured MCP server.
pub fn is_mcp_server(value: &Value) -> bool {
    if !value.is_object() {
        return false;
    }
    let server = McpServer::from_value(value);
    if validate_mcp_server_metadata(&server).is_err() || validate_mcp_exposure_raw(value).is_err() {
        return false;
    }
    if value
        .get("id")
        .and_then(Value::as_str)
        .is_none_or(|id| id.trim().is_empty() || id.chars().count() > MAX_CONFIG_ID_LENGTH)
    {
        return false;
    }
    if value.get("name").and_then(Value::as_str).is_none() {
        return false;
    }
    if !matches!(value.get("transport").and_then(Value::as_str), Some("stdio" | "http")) {
        return false;
    }
    if value.get("enabled").and_then(Value::as_bool).is_none() {
        return false;
    }
    let optional_string = |key: &str| value.get(key).is_none_or(|entry| entry.is_null() || entry.as_str().is_some());
    if !optional_string("command") || !optional_string("url") || !optional_string("presetId") {
        return false;
    }
    let optional_string_list = |key: &str| {
        value.get(key).is_none_or(|entry| {
            entry.is_null() || entry.as_array().is_some_and(|list| list.iter().all(|item| item.as_str().is_some()))
        })
    };
    if !optional_string_list("args") {
        return false;
    }
    let optional_string_map = |key: &str| {
        value.get(key).is_none_or(|entry| {
            entry.is_null() || entry.as_object().is_some_and(|map| map.values().all(|item| item.as_str().is_some()))
        })
    };
    if !optional_string_map("env") || !optional_string_map("headers") {
        return false;
    }
    if value.get("oauth").is_some_and(|entry| !entry.is_null() && entry.as_bool().is_none()) {
        return false;
    }
    true
}

/// The exposure-related fields a plan reads (`ExposureFields`).
pub fn hidden_tools_limit_text() -> String {
    format!(
        "Hidden MCP tools must be at most {} tool names of 1–{} characters.",
        MCP_HIDDEN_TOOLS_LIMITS.count, MCP_HIDDEN_TOOLS_LIMITS.name_chars
    )
}

/// Whether a hidden-tool list is within the documented bounds (used by config guards).
pub fn hidden_tools_are_valid(values: &[String]) -> bool {
    values.len() <= MCP_HIDDEN_TOOLS_LIMITS.count
        && values.iter().all(|value| is_valid_hidden_tool_name(value))
        && values.iter().collect::<std::collections::BTreeSet<_>>().len() == values.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_oauth_metadata_url_refuses_private_and_reserved_hosts_like_ts() {
        let remote = Some("https://mcp.example.com/mcp");
        for host in [
            "https://127.0.0.1/.well-known/oauth-authorization-server",
            "https://169.254.169.254/latest",
            "https://0.0.0.0/",
            "https://224.0.0.1/",
            "https://auth.localhost./",
            "https://[::1]/",
            "https://[::ffff:169.254.169.254]/",
            "https://[fe80::1]/",
            "https://[64:ff9b:1::1]/",
            "https://[2001::1]/",
        ] {
            let error = parse_mcp_oauth_metadata_url(host, remote).unwrap_err();
            assert_eq!(
                error,
                "OAuth metadata URL requires a non-loopback HTTPS URL without credentials or a fragment."
            );
        }
        assert_eq!(
            parse_mcp_oauth_metadata_url("https://auth.example.com/meta", remote).unwrap(),
            "https://auth.example.com/meta"
        );
        // A loopback service may name an HTTP loopback authority.
        assert!(parse_mcp_oauth_metadata_url("http://127.0.0.1:9/meta", Some("http://localhost:3000/mcp")).is_ok());
        assert_eq!(
            parse_mcp_oauth_metadata_url("https://u:p@auth.example.com/", remote).unwrap_err(),
            "OAuth metadata URL requires HTTPS, without credentials or a fragment."
        );
    }
}
