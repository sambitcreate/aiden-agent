//! `renderer/shared/mcp-oauth-config.ts`: the fixed loopback redirect and the URL checks every
//! OAuth endpoint, metadata document and provider-authenticated MCP URL goes through. The
//! loopback/private-host predicates live in `aiden_mcp::server` and are reused here.

use aiden_core::utf16_len;
use aiden_mcp::server::{is_disallowed_remote_oauth_host, is_mcp_loopback_service_url, parse_mcp_oauth_metadata_url};
use url::Url;

/// `MCP_OAUTH_LOOPBACK_PORT`: the fixed loopback port every sign-in redirects to (RFC 8252).
pub const MCP_OAUTH_LOOPBACK_PORT: u16 = 41_390;

/// The loopback names an MCP OAuth redirect may use (`McpOAuthLoopbackHost`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpOAuthLoopbackHost {
    /// `127.0.0.1`: the default, and the only one a pre-registered client uses.
    Ipv4,
    /// `localhost`: for servers that refuse to register `127.0.0.1`.
    Localhost,
}

impl McpOAuthLoopbackHost {
    /// The host as it reads in a redirect URI.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ipv4 => "127.0.0.1",
            Self::Localhost => "localhost",
        }
    }

    /// The other loopback name.
    #[must_use]
    pub fn alternate(self) -> Self {
        match self {
            Self::Ipv4 => Self::Localhost,
            Self::Localhost => Self::Ipv4,
        }
    }

    /// The loopback name `redirect_uri` uses, when it is one of the two.
    pub fn of(redirect_uri: &str) -> Option<Self> {
        match Url::parse(redirect_uri).ok()?.host_str()? {
            "127.0.0.1" => Some(Self::Ipv4),
            "localhost" => Some(Self::Localhost),
            _ => None,
        }
    }

    /// `mcpOAuthRedirectUriWithHost`: `redirect_uri` with this name, keeping its port and path.
    pub fn apply(self, redirect_uri: &str) -> Result<String, String> {
        let mut url = Url::parse(redirect_uri).map_err(|error| error.to_string())?;
        url.set_host(Some(self.as_str())).map_err(|error| error.to_string())?;
        Ok(url.to_string())
    }
}

/// `mcpOAuthLoopbackRedirectUri` on the fixed port.
pub fn mcp_oauth_loopback_redirect_uri(host: McpOAuthLoopbackHost) -> String {
    format!("http://{}:{MCP_OAUTH_LOOPBACK_PORT}/callback", host.as_str())
}

/// `MCP_OAUTH_REDIRECT_URI`: registered by default, and the one for a pre-registered client.
pub fn mcp_oauth_redirect_uri() -> String {
    mcp_oauth_loopback_redirect_uri(McpOAuthLoopbackHost::Ipv4)
}

/// `parseMcpOAuthEndpointUrl`: validate an OAuth discovery, authorization, registration or token
/// URL for `service_url` (loopback HTTP is allowed only for a loopback service).
pub fn parse_mcp_oauth_endpoint_url(value: &str, service_url: Option<&str>) -> Result<String, String> {
    parse_checked_oauth_url(value, is_mcp_loopback_service_url(service_url), "OAuth endpoint URL")
}

fn has_control_characters(value: &str) -> bool {
    value.chars().any(|character| (character as u32) <= 32 || character as u32 == 127)
}

fn parse_checked_oauth_url(value: &str, allow_loopback: bool, label: &str) -> Result<String, String> {
    if value.is_empty() || utf16_len(value) > 2048 || value.trim() != value || has_control_characters(value) {
        return Err(format!("{label} must be a URL of at most 2,048 characters."));
    }
    let Ok(url) = Url::parse(value) else {
        return Err(format!("{label} is invalid."));
    };
    if !url.username().is_empty()
        || url.password().is_some_and(|password| !password.is_empty())
        || url.fragment().is_some_and(|fragment| !fragment.is_empty())
    {
        let loopback = if allow_loopback { " (or HTTP on loopback)" } else { "" };
        return Err(format!("{label} requires HTTPS{loopback}, without credentials or a fragment."));
    }
    if allow_loopback {
        let loopback_http = url.scheme() == "http" && url.host_str().is_some_and(is_mcp_loopback_service_host);
        if url.scheme() != "https" && !loopback_http {
            return Err(format!("{label} requires HTTPS (or HTTP on loopback), without credentials or a fragment."));
        }
        return Ok(url.to_string());
    }
    if url.scheme() != "https" || url.host_str().is_none_or(is_disallowed_remote_oauth_host) {
        return Err(format!("{label} requires a non-loopback HTTPS URL without credentials or a fragment."));
    }
    Ok(url.to_string())
}

/// `isMcpLoopbackHost`: the exact hosts a loopback service may use.
pub fn is_mcp_loopback_service_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// `parseMcpOAuthMetadataUrl`: an explicit OAuth authority override. With no service URL (or an
/// empty one) loopback HTTP is allowed, as `mcpOAuthMetadataUrlForServer` requires.
pub fn parse_mcp_oauth_metadata_override_url(value: &str, service_url: Option<&str>) -> Result<String, String> {
    let has_service_url = service_url.is_some_and(|service| !service.trim().is_empty());
    if !has_service_url {
        return parse_checked_oauth_url(value, true, "OAuth metadata URL");
    }
    parse_mcp_oauth_metadata_url(value, service_url)
}
