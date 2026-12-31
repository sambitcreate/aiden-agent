//! `main/services/mcp-oauth-metadata.ts`: RFC 8414 authorization-server metadata, RFC 9728
//! protected-resource metadata, and an explicit configured metadata document. Documents are
//! structurally checked and unknown members are kept, so an extension such as the OIDC
//! authorization-response `iss` parameter survives parsing.

use std::collections::BTreeMap;
use std::time::Duration;

use aiden_json::{Object, Value};

use crate::client::{McpOAuthFailure, parse_authorization_server_metadata};
use crate::http::{HttpClient, HttpRequest};
use crate::urls::{parse_mcp_oauth_endpoint_url, parse_mcp_oauth_metadata_override_url};

/// `MAX_MCP_OAUTH_METADATA_BYTES` (the override's 64 KiB transport limit).
pub const MAX_OAUTH_METADATA_BYTES: usize = 64 * 1024;

/// `AuthorizationServerMetadata`, structurally checked; unknown members are kept.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthorizationServerMetadata {
    /// `issuer`.
    pub issuer: String,
    /// `authorization_endpoint`.
    pub authorization_endpoint: String,
    /// `token_endpoint`.
    pub token_endpoint: String,
    /// `registration_endpoint`.
    pub registration_endpoint: Option<String>,
    /// `response_types_supported`.
    pub response_types_supported: Vec<String>,
    /// Every other member, in document order.
    pub extra: Object,
}

impl AuthorizationServerMetadata {
    /// A metadata document from JSON, `None` when a required member is wrong.
    pub fn from_value(value: &Value) -> Option<Self> {
        parse_authorization_server_metadata(value)
    }

    /// The document as JSON (typed members first, then the kept ones).
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("issuer".to_owned(), Value::from(self.issuer.as_str()));
        object.insert("authorization_endpoint".to_owned(), Value::from(self.authorization_endpoint.as_str()));
        object.insert("token_endpoint".to_owned(), Value::from(self.token_endpoint.as_str()));
        object.insert(
            "response_types_supported".to_owned(),
            Value::Array(self.response_types_supported.iter().map(|text| Value::from(text.as_str())).collect()),
        );
        if let Some(endpoint) = &self.registration_endpoint {
            object.insert("registration_endpoint".to_owned(), Value::from(endpoint.as_str()));
        }
        for (key, entry) in &self.extra {
            object.insert(key.clone(), entry.clone());
        }
        Value::Object(object)
    }

    /// Every address it names, its issuer included.
    pub(crate) fn addresses(&self) -> impl Iterator<Item = &str> {
        [&self.issuer, &self.authorization_endpoint, &self.token_endpoint]
            .into_iter()
            .chain(&self.registration_endpoint)
            .map(String::as_str)
    }

    /// `authorization_response_iss_parameter_supported === true`.
    pub fn requires_authorization_response_iss(&self) -> bool {
        self.extra.get("authorization_response_iss_parameter_supported").and_then(Value::as_bool) == Some(true)
    }

    /// `client_id_metadata_document_supported === true`.
    pub fn supports_client_metadata_document(&self) -> bool {
        self.extra.get("client_id_metadata_document_supported").and_then(Value::as_bool) == Some(true)
    }

    /// `token_endpoint_auth_methods_supported` (empty when not listed).
    pub fn token_endpoint_auth_methods(&self) -> Vec<String> {
        self.extra
            .get("token_endpoint_auth_methods_supported")
            .and_then(Value::as_array)
            .map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// `code_challenge_methods_supported`, when listed.
    pub fn code_challenge_methods(&self) -> Option<Vec<String>> {
        self.extra
            .get("code_challenge_methods_supported")
            .and_then(Value::as_array)
            .map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    }
}

/// `OAuthProtectedResourceMetadata`: the resource indicator and the authorization servers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProtectedResourceMetadata {
    /// `resource`.
    pub resource: String,
    /// `authorization_servers`.
    pub authorization_servers: Vec<String>,
    /// `scopes_supported`.
    pub scopes_supported: Option<Vec<String>>,
    /// Every other member, in document order.
    pub extra: Object,
}

impl ProtectedResourceMetadata {
    /// Parse a protected-resource document; `None` when `resource` is not a string.
    pub fn from_value(value: &Value) -> Option<Self> {
        let resource = value.get("resource")?.as_str()?.to_owned();
        let authorization_servers = string_list(value.get("authorization_servers")).unwrap_or_default();
        let scopes_supported = string_list(value.get("scopes_supported"));
        let mut extra = value.as_object()?.clone();
        for key in ["resource", "authorization_servers", "scopes_supported"] {
            extra.remove(key);
        }
        Some(Self { resource, authorization_servers, scopes_supported, extra })
    }

    /// The document as JSON.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("resource".to_owned(), Value::from(self.resource.as_str()));
        object.insert(
            "authorization_servers".to_owned(),
            Value::Array(self.authorization_servers.iter().map(|text| Value::from(text.as_str())).collect()),
        );
        if let Some(scopes) = &self.scopes_supported {
            object.insert(
                "scopes_supported".to_owned(),
                Value::Array(scopes.iter().map(|text| Value::from(text.as_str())).collect()),
            );
        }
        for (key, entry) in &self.extra {
            object.insert(key.clone(), entry.clone());
        }
        Value::Object(object)
    }
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

/// `OAuthDiscoveryState`: what one sign-in discovered, kept for the code exchange.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiscoveryState {
    /// The selected authorization server.
    pub authorization_server_url: String,
    /// Its metadata document, when it served one.
    pub authorization_server_metadata: Option<AuthorizationServerMetadata>,
    /// The protected-resource metadata URL that was read, when one was.
    pub resource_metadata_url: Option<String>,
    /// The protected-resource document, when one was read.
    pub resource_metadata: Option<ProtectedResourceMetadata>,
    /// Every other member, in document order.
    pub extra: Object,
}

impl DiscoveryState {
    /// Whether the addresses of [`Self::authorization_server`] are only Pi's fallback: the server
    /// had no document at any place it may describe itself.
    pub fn is_guessed(&self) -> bool {
        self.authorization_server_metadata.is_none()
    }

    /// Whether this found no protected-resource document because it did not look at `named`, the place
    /// a 401 says it is.
    pub(crate) fn missed(&self, named: Option<&str>) -> bool {
        named.is_some() && self.resource_metadata.is_none() && self.resource_metadata_url.as_deref() != named
    }

    /// Where the authorization server is asked: as its document says, or, when it has none, at the
    /// addresses Pi falls back to (`flow.js`: `/authorize`, `/token` and `/register` of its origin).
    ///
    /// # Errors
    /// Returns an error when the selected server is not an address.
    pub fn authorization_server(&self) -> Result<AuthorizationServerMetadata, McpOAuthFailure> {
        if let Some(metadata) = &self.authorization_server_metadata {
            return Ok(metadata.clone());
        }
        let url = url::Url::parse(&self.authorization_server_url);
        let at = |path: &str| url.as_ref().ok().and_then(|url| url.join(path).ok()).map(String::from);
        let (Some(authorization_endpoint), Some(token_endpoint)) = (at("/authorize"), at("/token")) else {
            return Err(McpOAuthFailure::plain("OAuth discovery is unavailable."));
        };
        Ok(AuthorizationServerMetadata {
            issuer: self.authorization_server_url.clone(),
            authorization_endpoint,
            token_endpoint,
            registration_endpoint: at("/register"),
            response_types_supported: vec!["code".to_owned()],
            extra: Object::new(),
        })
    }

    /// The document as JSON.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("authorizationServerUrl".to_owned(), Value::from(self.authorization_server_url.as_str()));
        if let Some(metadata) = &self.authorization_server_metadata {
            object.insert("authorizationServerMetadata".to_owned(), metadata.to_value());
        }
        if let Some(url) = &self.resource_metadata_url {
            object.insert("resourceMetadataUrl".to_owned(), Value::from(url.as_str()));
        }
        if let Some(resource) = &self.resource_metadata {
            object.insert("resourceMetadata".to_owned(), resource.to_value());
        }
        for (key, entry) in &self.extra {
            object.insert(key.clone(), entry.clone());
        }
        Value::Object(object)
    }

    /// A discovery state from JSON (the shape `to_value` writes).
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let authorization_server_url = object.get("authorizationServerUrl")?.as_str()?.to_owned();
        Some(Self {
            authorization_server_url,
            authorization_server_metadata: object
                .get("authorizationServerMetadata")
                .and_then(AuthorizationServerMetadata::from_value),
            resource_metadata_url: object.get("resourceMetadataUrl").and_then(Value::as_str).map(str::to_owned),
            resource_metadata: object.get("resourceMetadata").and_then(ProtectedResourceMetadata::from_value),
            extra: Object::new(),
        })
    }
}

/// The injected parts of an override fetch (`McpFetchPolicyOptions`).
pub struct MetadataOverrideOptions<'a> {
    /// The MCP server URL the metadata is for.
    pub service_url: &'a str,
    /// The server's configured headers (sent only to the service origin).
    pub service_headers: &'a BTreeMap<String, String>,
    /// Request timeout.
    pub timeout: Duration,
    /// Checked before and after the request; a superseded connection fails.
    pub is_current: Option<&'a dyn Fn() -> bool>,
}

fn ensure_current(options: &MetadataOverrideOptions<'_>) -> Result<(), McpOAuthFailure> {
    if options.is_current.is_some_and(|is_current| !is_current()) {
        return Err(McpOAuthFailure::plain("MCP connection is no longer current."));
    }
    Ok(())
}

fn same_origin(left: &str, right: &str) -> bool {
    let (Ok(left), Ok(right)) = (url::Url::parse(left), url::Url::parse(right)) else {
        return false;
    };
    left.origin() == right.origin()
}

/// `loadMcpOAuthMetadataOverride`: a configured authorization-metadata document, plus the
/// service's own protected-resource metadata for its `resource` indicator and scopes. The
/// document may name a different issuer, but no endpoint may leave HTTPS, loopback, plaintext or
/// credentials behind.
pub fn load_mcp_oauth_metadata_override(
    http: &dyn HttpClient,
    metadata_url: &str,
    options: &MetadataOverrideOptions<'_>,
) -> Result<DiscoveryState, McpOAuthFailure> {
    let url = parse_mcp_oauth_metadata_override_url(metadata_url, Some(options.service_url))
        .map_err(|message| McpOAuthFailure::plain("OAuth metadata document is invalid.").with_detail(message))?;
    ensure_current(options)?;
    let mut request = HttpRequest::get(&url).with_timeout(options.timeout).with_max_bytes(MAX_OAUTH_METADATA_BYTES);
    if same_origin(&url, options.service_url) {
        for (name, value) in options.service_headers {
            request = request.with_header(name, value);
        }
    }
    let response = http.send(&request)?;
    ensure_current(options)?;
    if response.status >= 400 {
        return Err(McpOAuthFailure::plain(format!("OAuth metadata request failed (HTTP {}).", response.status)));
    }
    if response.truncated {
        return Err(McpOAuthFailure::plain(crate::http::TRANSPORT_LIMIT_EXCEEDED));
    }
    let parsed = aiden_json::parse(&response.text()).unwrap_or(Value::Null);
    let Some(metadata) = parse_authorization_server_metadata(&parsed) else {
        return Err(McpOAuthFailure::plain("OAuth metadata document is invalid."));
    };
    for endpoint in metadata.addresses() {
        parse_mcp_oauth_endpoint_url(endpoint, Some(options.service_url)).map_err(McpOAuthFailure::plain)?;
    }
    // A missing protected-resource document is tolerated; an insecure endpoint it names is not.
    let resource_metadata = match discover_protected_resource_metadata(
        http,
        options.service_url,
        None,
        &BTreeMap::new(),
        options.timeout,
    ) {
        Ok(resource) => resource,
        Err(failure)
            if failure.message().contains("transport limit") || failure.message().contains("no longer current") =>
        {
            return Err(failure);
        }
        Err(_) => None,
    };
    if let Some(resource) = &resource_metadata {
        for server in &resource.authorization_servers {
            parse_mcp_oauth_endpoint_url(server, Some(options.service_url)).map_err(McpOAuthFailure::plain)?;
        }
    }
    Ok(DiscoveryState {
        authorization_server_url: metadata.issuer.clone(),
        authorization_server_metadata: Some(metadata),
        resource_metadata_url: None,
        resource_metadata,
        extra: Object::new(),
    })
}

/// `discoverProtectedResourceMetadata`: the RFC 9728 document for `service_url`, at the place a 401
/// named (`metadata_url`) or at the service's own well-known addresses. Follows only same-origin
/// redirects and never carries the server's headers to a hop. `None` is a discovery miss (a 404, an
/// unreadable document, or a cross-origin redirect).
///
/// # Errors
/// Returns an error when the named place is not a safe address, or on a network failure.
pub fn discover_protected_resource_metadata(
    http: &dyn HttpClient,
    service_url: &str,
    metadata_url: Option<&str>,
    service_headers: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<Option<ProtectedResourceMetadata>, McpOAuthFailure> {
    if let Some(metadata_url) = metadata_url {
        let url = parse_mcp_oauth_endpoint_url(metadata_url, Some(service_url)).map_err(McpOAuthFailure::plain)?;
        let Ok(url) = url::Url::parse(url.as_str()) else { return Ok(None) };
        return protected_resource_document(http, url, service_url, service_headers, timeout).map(|(_, found)| found);
    }
    let Ok(mut url) = url::Url::parse(service_url) else {
        return Ok(None);
    };
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_query(None);
    url.set_fragment(None);
    let mut at = |suffix: &str| {
        url.set_path(&format!("/.well-known/oauth-protected-resource{suffix}"));
        protected_resource_document(http, url.clone(), service_url, service_headers, timeout)
    };
    let (status, found) = at(&path)?;
    // Without one for its path, a service may have one for its whole origin.
    if !path.is_empty() && is_discovery_miss(status) {
        return at("").map(|(_, found)| found);
    }
    Ok(found)
}

/// `isDiscoveryMiss`: the document is not at this address, so the next one is tried.
pub(crate) const fn is_discovery_miss(status: u16) -> bool {
    matches!(status, 400..=499 | 502)
}

/// The document at `url`, with the status of the last answer.
fn protected_resource_document(
    http: &dyn HttpClient,
    mut url: url::Url,
    service_url: &str,
    service_headers: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<(u16, Option<ProtectedResourceMetadata>), McpOAuthFailure> {
    let start = url.clone();
    let mut carry_headers = same_origin(url.as_str(), service_url);
    let mut status = 0;
    for _ in 0..4 {
        let mut request = HttpRequest::get(url.as_str()).with_timeout(timeout);
        if carry_headers {
            for (name, value) in service_headers {
                request = request.with_header(name, value);
            }
        }
        let response = http.send(&request)?;
        status = response.status;
        if (300..400).contains(&status) {
            let Some(location) = response.header("location") else { return Ok((status, None)) };
            let Ok(next) = url.join(location) else { return Ok((status, None)) };
            // Only the document's own origin may be followed, and never with the service's headers.
            if !same_origin(next.as_str(), start.as_str()) {
                return Ok((status, None));
            }
            url = next;
            carry_headers = false;
            continue;
        }
        if !(200..300).contains(&status) {
            return Ok((status, None));
        }
        let parsed = aiden_json::parse(&response.text()).unwrap_or(Value::Null);
        return Ok((status, ProtectedResourceMetadata::from_value(&parsed)));
    }
    Ok((status, None))
}
