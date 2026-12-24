//! `main/services/mcp-oauth-session.ts`: the stored session, its binding, grant identity, step-up
//! scopes, compare-and-set token merges, the authorization flow state machine and the sign-in
//! state Settings reads.

use std::sync::{Mutex, OnceLock};

use aiden_core::IdSource;
use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};
use url::Url;

use crate::metadata::DiscoveryState;
use crate::urls::{parse_mcp_oauth_endpoint_url, parse_mcp_oauth_metadata_override_url};

/// `MCP_REJECTED_REFRESH_RESTORE_MS`: how long a rotation of a rejected refresh token may still
/// be restored.
pub const MCP_REJECTED_REFRESH_RESTORE_MS: f64 = 5.0 * 60_000.0;

/// `MCP_TOKEN_REFRESH_SKEW_MS`: access tokens this close to expiry are refreshed first.
pub const MCP_TOKEN_REFRESH_SKEW_MS: f64 = 30_000.0;

/// `MAX_CALLBACK_DESCRIPTION_CHARS`.
pub const MAX_CALLBACK_DESCRIPTION_CHARS: usize = 300;

/// `McpOAuthCancelledError`: sign-in stopped; callers report it quietly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOAuthCancelledError {
    /// Another sign-in for the same server committed first, rather than the user cancelling.
    pub completed_elsewhere: bool,
}

impl std::fmt::Display for McpOAuthCancelledError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(if self.completed_elsewhere {
            "Sign-in completed in another window."
        } else {
            "Sign-in was cancelled."
        })
    }
}

impl std::error::Error for McpOAuthCancelledError {}

/// `OAuthClientInformationMixed`: the stored dynamic client registration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientInformation {
    /// `client_id`.
    pub client_id: String,
    /// `redirect_uris`.
    pub redirect_uris: Vec<String>,
    /// `client_secret`, absent for a public client.
    pub client_secret: Option<String>,
    /// `client_secret_expires_at`, seconds since the epoch; `0` never expires.
    pub client_secret_expires_at: Option<f64>,
    /// `token_endpoint_auth_method`.
    pub token_endpoint_auth_method: Option<String>,
    /// Every other member, in document order.
    pub extra: Object,
}

impl ClientInformation {
    /// A public registration for `client_id`.
    pub fn new(client_id: impl Into<String>) -> Self {
        Self { client_id: client_id.into(), ..Self::default() }
    }

    /// The members the session store keeps, in the TS order.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("client_id".to_owned(), Value::from(self.client_id.as_str()));
        if !self.redirect_uris.is_empty() {
            object.insert(
                "redirect_uris".to_owned(),
                Value::Array(self.redirect_uris.iter().map(|uri| Value::from(uri.as_str())).collect()),
            );
        }
        if let Some(secret) = &self.client_secret {
            object.insert("client_secret".to_owned(), Value::from(secret.as_str()));
        }
        if let Some(expires) = self.client_secret_expires_at {
            object.insert("client_secret_expires_at".to_owned(), Value::Number(expires));
        }
        if let Some(method) = &self.token_endpoint_auth_method {
            object.insert("token_endpoint_auth_method".to_owned(), Value::from(method.as_str()));
        }
        for (key, entry) in &self.extra {
            object.insert(key.clone(), entry.clone());
        }
        Value::Object(object)
    }

    /// Parse one registration leniently (the client id must be a non-empty string).
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let client_id = object.get("client_id")?.as_str()?.to_owned();
        if client_id.is_empty() {
            return None;
        }
        let redirect_uris = object
            .get("redirect_uris")
            .and_then(Value::as_array)
            .map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let secret =
            object.get("client_secret").and_then(Value::as_str).filter(|secret| !secret.is_empty()).map(str::to_owned);
        let mut extra = object.clone();
        for key in
            ["client_id", "redirect_uris", "client_secret", "client_secret_expires_at", "token_endpoint_auth_method"]
        {
            extra.remove(key);
        }
        Some(Self {
            client_id,
            redirect_uris,
            client_secret: secret,
            client_secret_expires_at: object.get("client_secret_expires_at").and_then(Value::as_f64),
            token_endpoint_auth_method: object
                .get("token_endpoint_auth_method")
                .and_then(Value::as_str)
                .map(str::to_owned),
            extra,
        })
    }
}

/// `OAuthTokens`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OAuthTokens {
    /// `access_token`.
    pub access_token: String,
    /// `token_type`.
    pub token_type: String,
    /// `refresh_token`.
    pub refresh_token: Option<String>,
    /// `scope`.
    pub scope: Option<String>,
    /// `expires_in`, seconds; may be fractional.
    pub expires_in: Option<f64>,
    /// Every other member, in document order.
    pub extra: Object,
}

impl OAuthTokens {
    /// A bearer token with no lifetime.
    pub fn bearer(access_token: impl Into<String>) -> Self {
        Self { access_token: access_token.into(), token_type: "Bearer".to_owned(), ..Self::default() }
    }

    /// The members the session store keeps, in the TS order.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("access_token".to_owned(), Value::from(self.access_token.as_str()));
        object.insert("token_type".to_owned(), Value::from(self.token_type.as_str()));
        if let Some(refresh) = &self.refresh_token {
            object.insert("refresh_token".to_owned(), Value::from(refresh.as_str()));
        }
        if let Some(scope) = &self.scope {
            object.insert("scope".to_owned(), Value::from(scope.as_str()));
        }
        if let Some(expires_in) = self.expires_in {
            object.insert("expires_in".to_owned(), Value::Number(expires_in));
        }
        for (key, entry) in &self.extra {
            object.insert(key.clone(), entry.clone());
        }
        Value::Object(object)
    }

    /// Parse one token set leniently.
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let access_token = object.get("access_token")?.as_str()?.to_owned();
        let token_type = object.get("token_type").and_then(Value::as_str).unwrap_or("Bearer").to_owned();
        let mut extra = object.clone();
        for key in ["access_token", "token_type", "refresh_token", "scope", "expires_in"] {
            extra.remove(key);
        }
        Some(Self {
            access_token,
            token_type,
            refresh_token: object.get("refresh_token").and_then(Value::as_str).map(str::to_owned),
            scope: object.get("scope").and_then(Value::as_str).map(str::to_owned),
            expires_in: object.get("expires_in").and_then(Value::as_f64),
            extra,
        })
    }
}

/// `McpRejectedRefresh`: the refresh token a background connection saw rejected, as a hash.
#[derive(Debug, Clone, PartialEq)]
pub struct RejectedRefresh {
    /// SHA-256 (hex) of the rejected refresh token.
    pub refresh_token_hash: String,
    /// The grant the rejected tokens belonged to.
    pub grant_id: Option<String>,
    /// When the tokens were removed (ms since the epoch).
    pub at: f64,
}

/// `McpOAuthSession`: everything stored for one server's browser sign-in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpOAuthSession {
    /// The protected-resource binding this registration and these tokens belong to.
    pub authorization_binding: Option<String>,
    /// The stored dynamic client registration.
    pub client_information: Option<ClientInformation>,
    /// The tokens.
    pub tokens: Option<OAuthTokens>,
    /// The PKCE verifier of a sign-in in progress.
    pub code_verifier: Option<String>,
    /// Last granted scopes, kept across token invalidation and step-up sign-in.
    pub granted_scope: Option<String>,
    /// The opaque id of the user's explicit authorization.
    pub grant_id: Option<String>,
    /// A refresh token a background connection gave up on.
    pub rejected_refresh: Option<RejectedRefresh>,
    /// When `tokens.access_token` expires (ms since the epoch).
    pub expires_at: Option<f64>,
    /// Every other member, in document order.
    pub extra: Object,
}

impl McpOAuthSession {
    /// An empty session bound to `binding`.
    pub fn bound(binding: impl Into<String>) -> Self {
        Self { authorization_binding: Some(binding.into()), ..Self::default() }
    }

    /// The stored JSON (`JSON.stringify(session)` field order).
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        if let Some(binding) = &self.authorization_binding {
            object.insert("authorizationBinding".to_owned(), Value::from(binding.as_str()));
        }
        if let Some(information) = &self.client_information {
            object.insert("clientInformation".to_owned(), information.to_value());
        }
        if let Some(tokens) = &self.tokens {
            object.insert("tokens".to_owned(), tokens.to_value());
        }
        if let Some(verifier) = &self.code_verifier {
            object.insert("codeVerifier".to_owned(), Value::from(verifier.as_str()));
        }
        if let Some(scope) = &self.granted_scope {
            object.insert("grantedScope".to_owned(), Value::from(scope.as_str()));
        }
        if let Some(grant_id) = &self.grant_id {
            object.insert("grantId".to_owned(), Value::from(grant_id.as_str()));
        }
        if let Some(marker) = &self.rejected_refresh {
            let mut entry = Object::new();
            entry.insert("refreshTokenHash".to_owned(), Value::from(marker.refresh_token_hash.as_str()));
            if let Some(grant_id) = &marker.grant_id {
                entry.insert("grantId".to_owned(), Value::from(grant_id.as_str()));
            }
            entry.insert("at".to_owned(), Value::Number(marker.at));
            object.insert("rejectedRefresh".to_owned(), Value::Object(entry));
        }
        if let Some(expires_at) = self.expires_at {
            object.insert("expiresAt".to_owned(), Value::Number(expires_at));
        }
        for (key, entry) in &self.extra {
            object.insert(key.clone(), entry.clone());
        }
        Value::Object(object)
    }

    /// The stored JSON text, as the encrypted store keeps it.
    pub fn to_json_text(&self) -> String {
        aiden_json::to_string(&self.to_value())
    }

    /// Parse stored JSON text.
    pub fn from_json_text(text: &str) -> Result<Self, String> {
        let value = aiden_json::parse(text).map_err(|error| error.to_string())?;
        parse_mcp_oauth_session(&value)
    }

    /// The tokens and grant a provider last observed.
    pub fn observed_tokens(&self) -> Option<ObservedTokens> {
        let tokens = self.tokens.as_ref()?;
        Some(ObservedTokens {
            access_token: tokens.access_token.clone(),
            refresh_token: tokens.refresh_token.clone(),
            grant_id: self.grant_id.clone(),
        })
    }
}

/// `refreshTokenHash`.
pub fn refresh_token_hash(refresh_token: &str) -> String {
    sha256_hex(refresh_token.as_bytes())
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `parseMcpOAuthSession`: validate decrypted session structure while keeping compatible future
/// fields. Advisory members (the rejected-refresh marker, the expiry) are dropped when malformed.
pub fn parse_mcp_oauth_session(value: &Value) -> Result<McpOAuthSession, String> {
    let Some(object) = value.as_object() else {
        return Err("MCP OAuth session must be a JSON object.".to_owned());
    };
    let mut session = McpOAuthSession::default();
    if let Some(binding) = object.get("authorizationBinding") {
        match binding.as_str().filter(|binding| !binding.is_empty()) {
            Some(binding) => session.authorization_binding = Some(binding.to_owned()),
            None => return Err("MCP OAuth authorization binding is malformed.".to_owned()),
        }
    }
    if let Some(verifier) = object.get("codeVerifier") {
        match verifier.as_str() {
            Some(verifier) => session.code_verifier = Some(verifier.to_owned()),
            None => return Err("MCP OAuth PKCE verifier is malformed.".to_owned()),
        }
    }
    if let Some(scope) = object.get("grantedScope") {
        match scope.as_str() {
            Some(scope) => session.granted_scope = Some(scope.to_owned()),
            None => return Err("MCP OAuth granted scope is malformed.".to_owned()),
        }
    }
    if let Some(grant_id) = object.get("grantId") {
        match grant_id.as_str().filter(|grant_id| !grant_id.is_empty()) {
            Some(grant_id) => session.grant_id = Some(grant_id.to_owned()),
            None => return Err("MCP OAuth grant id is malformed.".to_owned()),
        }
    }
    if let Some(marker) = object.get("rejectedRefresh") {
        let parsed = marker.as_object().and_then(|marker| {
            let hash = marker.get("refreshTokenHash")?.as_str()?;
            if !is_hex64(hash) {
                return None;
            }
            let grant_id = match marker.get("grantId") {
                None => None,
                Some(entry) => Some(entry.as_str().filter(|id| !id.is_empty())?.to_owned()),
            };
            let at = marker.get("at")?.as_f64()?;
            at.is_finite().then(|| RejectedRefresh { refresh_token_hash: hash.to_owned(), grant_id, at })
        });
        session.rejected_refresh = parsed;
    }
    if let Some(expires) =
        object.get("expiresAt").and_then(Value::as_f64).filter(|expires| expires.is_finite() && *expires >= 0.0)
    {
        session.expires_at = Some(expires);
    }
    if let Some(information) = object.get("clientInformation") {
        let Some(information) = information.as_object() else {
            return Err("MCP OAuth client information is malformed.".to_owned());
        };
        let client_id = information.get("client_id").and_then(Value::as_str).filter(|id| !id.is_empty());
        let Some(client_id) = client_id else {
            return Err("MCP OAuth client information is malformed.".to_owned());
        };
        let redirect_uris = match information.get("redirect_uris") {
            None => Vec::new(),
            Some(entry) => {
                let Some(entries) = entry.as_array() else {
                    return Err("MCP OAuth client information is malformed.".to_owned());
                };
                let mut uris = Vec::new();
                for entry in entries {
                    let Some(uri) = entry.as_str().filter(|uri| !uri.is_empty()) else {
                        return Err("MCP OAuth client information is malformed.".to_owned());
                    };
                    uris.push(uri.to_owned());
                }
                uris
            }
        };
        let secret = match information.get("client_secret") {
            None => None,
            Some(entry) => match entry.as_str().filter(|secret| !secret.is_empty()) {
                Some(secret) => Some(secret.to_owned()),
                None => return Err("MCP OAuth client secret is malformed.".to_owned()),
            },
        };
        let secret_expiry = match information.get("client_secret_expires_at") {
            None => None,
            Some(entry) => match entry.as_f64().filter(|expires| expires.is_finite() && *expires >= 0.0) {
                Some(expires) => Some(expires),
                None => return Err("MCP OAuth client secret is malformed.".to_owned()),
            },
        };
        let mut extra = information.clone();
        for key in
            ["client_id", "redirect_uris", "client_secret", "client_secret_expires_at", "token_endpoint_auth_method"]
        {
            extra.remove(key);
        }
        session.client_information = Some(ClientInformation {
            client_id: client_id.to_owned(),
            redirect_uris,
            client_secret: secret,
            client_secret_expires_at: secret_expiry,
            token_endpoint_auth_method: information
                .get("token_endpoint_auth_method")
                .and_then(Value::as_str)
                .map(str::to_owned),
            extra,
        });
    }
    if let Some(tokens) = object.get("tokens") {
        let Some(tokens) = tokens.as_object() else {
            return Err("MCP OAuth tokens are malformed.".to_owned());
        };
        let access_token = tokens.get("access_token").and_then(Value::as_str).filter(|token| !token.is_empty());
        let token_type = tokens.get("token_type").and_then(Value::as_str).filter(|kind| !kind.is_empty());
        let (Some(access_token), Some(token_type)) = (access_token, token_type) else {
            return Err("MCP OAuth tokens are malformed.".to_owned());
        };
        if tokens.get("refresh_token").is_some_and(|entry| entry.as_str().is_none()) {
            return Err("MCP OAuth tokens are malformed.".to_owned());
        }
        if tokens.get("scope").is_some_and(|entry| entry.as_str().is_none()) {
            return Err("MCP OAuth tokens are malformed.".to_owned());
        }
        let expires_in = match tokens.get("expires_in") {
            None => None,
            Some(entry) => match entry.as_f64().filter(|expires| expires.is_finite() && *expires >= 0.0) {
                Some(expires) => Some(expires),
                None => return Err("MCP OAuth tokens are malformed.".to_owned()),
            },
        };
        let mut extra = tokens.clone();
        for key in ["access_token", "token_type", "refresh_token", "scope", "expires_in"] {
            extra.remove(key);
        }
        session.tokens = Some(OAuthTokens {
            access_token: access_token.to_owned(),
            token_type: token_type.to_owned(),
            refresh_token: tokens.get("refresh_token").and_then(Value::as_str).map(str::to_owned),
            scope: tokens.get("scope").and_then(Value::as_str).map(str::to_owned),
            expires_in,
            extra,
        });
    }
    let mut extra = object.clone();
    for key in [
        "authorizationBinding",
        "clientInformation",
        "tokens",
        "codeVerifier",
        "grantedScope",
        "grantId",
        "rejectedRefresh",
        "expiresAt",
    ] {
        extra.remove(key);
    }
    session.extra = extra;
    Ok(session)
}

/// `mcpAuthorizationBinding`: what stored registrations and tokens belong to.
pub fn mcp_authorization_binding(
    url: &str,
    auth_server_metadata_url: Option<&str>,
    client_identity: Option<&str>,
) -> Result<String, String> {
    let mut parsed = Url::parse(url).map_err(|error| error.to_string())?;
    parsed.set_fragment(None);
    let trimmed = parsed.path().trim_end_matches('/').to_owned();
    parsed.set_path(if trimmed.is_empty() { "/" } else { &trimmed });
    let resource = parsed.to_string();
    if auth_server_metadata_url.is_none() && client_identity.is_none() {
        return Ok(resource);
    }
    let metadata = match auth_server_metadata_url {
        Some(value) => Value::from(parse_mcp_oauth_metadata_override_url(value, Some(&resource))?),
        None => Value::Null,
    };
    let identity = client_identity.map_or(Value::Null, Value::from);
    Ok(aiden_json::to_string(&Value::Array(vec![Value::from(resource), metadata, identity])))
}

/// `sessionMatchesMcpBinding`.
pub fn session_matches_mcp_binding(session: &McpOAuthSession, binding: &str) -> bool {
    session.authorization_binding.as_deref() == Some(binding)
}

/// `usableMcpClientInformation`: `None` once the server-issued client secret expired (`0` never
/// expires).
pub fn usable_mcp_client_information(
    information: Option<&ClientInformation>,
    now_ms: f64,
) -> Option<ClientInformation> {
    let information = information?;
    if let (Some(_), Some(expires_at)) = (&information.client_secret, information.client_secret_expires_at)
        && expires_at > 0.0
        && expires_at * 1000.0 <= now_ms
    {
        return None;
    }
    Some(information.clone())
}

/// `sessionWithMcpClientInformation`: persist a registration into a bound session.
pub fn session_with_mcp_client_information(
    session: &McpOAuthSession,
    binding: &str,
    information: &ClientInformation,
) -> McpOAuthSession {
    let mut information = information.clone();
    if information.client_secret.as_deref().is_none_or(str::is_empty) {
        information.client_secret = None;
        information.client_secret_expires_at = None;
    } else if information.client_secret_expires_at.is_some_and(|expires| !expires.is_finite() || expires < 0.0) {
        information.client_secret_expires_at = None;
    }
    McpOAuthSession {
        authorization_binding: Some(binding.to_owned()),
        client_information: Some(information),
        ..session.clone()
    }
}

/// `sessionForFreshMcpAuthorization`: start an explicit re-authorization. Tokens, the PKCE
/// verifier and the stored client registration are left behind; granted scopes carry over.
pub fn session_for_fresh_mcp_authorization(session: &McpOAuthSession, binding: &str) -> McpOAuthSession {
    if !session_matches_mcp_binding(session, binding) {
        return McpOAuthSession::bound(binding);
    }
    let granted_scope = session
        .tokens
        .as_ref()
        .and_then(|tokens| tokens.scope.clone())
        .filter(|scope| !scope.is_empty())
        .or_else(|| session.granted_scope.clone());
    McpOAuthSession { authorization_binding: Some(binding.to_owned()), granted_scope, ..McpOAuthSession::default() }
}

/// `sessionForMcpAuthorizationAttempt`: the replacement session an explicit authorization starts
/// from, with a fresh grant id.
pub fn session_for_mcp_authorization_attempt(
    session: &McpOAuthSession,
    binding: &str,
    grant_id: impl Into<String>,
) -> McpOAuthSession {
    McpOAuthSession { grant_id: Some(grant_id.into()), ..session_for_fresh_mcp_authorization(session, binding) }
}

fn joined_scope(session: &McpOAuthSession) -> Option<String> {
    session
        .tokens
        .as_ref()
        .and_then(|tokens| tokens.scope.clone())
        .filter(|scope| !scope.is_empty())
        .or_else(|| session.granted_scope.clone())
}

/// `sessionWithSavedMcpTokens`: merge tokens the flow hands back into a bound session.
pub fn session_with_saved_mcp_tokens(
    session: &McpOAuthSession,
    binding: &str,
    tokens: &OAuthTokens,
    requested_scope: Option<&str>,
    now_ms: f64,
) -> McpOAuthSession {
    let granted_scope = tokens
        .scope
        .clone()
        .filter(|scope| !scope.is_empty())
        .or_else(|| requested_scope.filter(|scope| !scope.is_empty()).map(str::to_owned))
        .or_else(|| joined_scope(session));
    let expires_at = tokens
        .expires_in
        .filter(|lifetime| lifetime.is_finite() && *lifetime >= 0.0)
        .map(|lifetime| now_ms + lifetime * 1000.0);
    McpOAuthSession {
        authorization_binding: Some(binding.to_owned()),
        client_information: session.client_information.clone(),
        tokens: Some(tokens.clone()),
        code_verifier: session.code_verifier.clone(),
        granted_scope,
        grant_id: session.grant_id.clone(),
        rejected_refresh: None,
        expires_at,
        extra: session.extra.clone(),
    }
}

/// `mcpTokenRefreshDueAt`: when a background connection should refresh instead of sending the
/// token, or `None` when the expiry is unknown or nothing could refresh it.
pub fn mcp_token_refresh_due_at(session: &McpOAuthSession) -> Option<f64> {
    let tokens = session.tokens.as_ref()?;
    tokens.refresh_token.as_ref()?;
    let expires_at = session.expires_at?;
    let lifetime_ms = tokens.expires_in.map(|lifetime| lifetime * 1000.0).unwrap_or(f64::INFINITY);
    Some(expires_at - MCP_TOKEN_REFRESH_SKEW_MS.min(lifetime_ms / 2.0))
}

fn may_restore_rejected_refresh(session: &McpOAuthSession, observed: &ObservedTokens, now_ms: f64) -> bool {
    let Some(marker) = &session.rejected_refresh else { return false };
    let Some(refresh_token) = &observed.refresh_token else { return false };
    session.tokens.is_none()
        && marker.refresh_token_hash == refresh_token_hash(refresh_token)
        && marker.grant_id == observed.grant_id
        && session.grant_id == observed.grant_id
        && now_ms >= marker.at
        && now_ms - marker.at <= MCP_REJECTED_REFRESH_RESTORE_MS
}

/// The tokens a provider last read or received, and the grant they belonged to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObservedTokens {
    /// `access_token`.
    pub access_token: String,
    /// `refresh_token`.
    pub refresh_token: Option<String>,
    /// The grant they belonged to.
    pub grant_id: Option<String>,
}

impl ObservedTokens {
    /// From a token set and its grant.
    pub fn of(tokens: &OAuthTokens, grant_id: Option<&str>) -> Self {
        Self {
            access_token: tokens.access_token.clone(),
            refresh_token: tokens.refresh_token.clone(),
            grant_id: grant_id.map(str::to_owned),
        }
    }
}

/// `sessionWithRefreshedMcpTokens`: compare-and-set for a background refresh's response. `None`
/// keeps the stored session as it is.
pub fn session_with_refreshed_mcp_tokens(
    session: &McpOAuthSession,
    binding: &str,
    observed: Option<&ObservedTokens>,
    tokens: &OAuthTokens,
    requested_scope: Option<&str>,
    now_ms: f64,
) -> Option<McpOAuthSession> {
    if let Some(observed) = observed {
        let stale = session.tokens.as_ref().is_none_or(|stored| {
            stored.access_token != observed.access_token || stored.refresh_token != observed.refresh_token
        });
        if stale && !may_restore_rejected_refresh(session, observed, now_ms) {
            return None;
        }
    }
    Some(session_with_saved_mcp_tokens(session, binding, tokens, requested_scope, now_ms))
}

/// `mcpOAuthGrantIdentity`: the non-secret description of the authority a session grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthGrantIdentity {
    /// The resource binding.
    pub authorization_binding: Option<String>,
    /// The client registration id.
    pub client_id: Option<String>,
    /// The explicit authorization id.
    pub grant_id: Option<String>,
    /// The normalized granted scope.
    pub scope: Option<String>,
    /// Tokens are stored.
    pub authorized: bool,
    /// A refresh token is stored.
    pub refreshable: bool,
}

fn normalized_scope(scope: Option<&str>) -> Option<String> {
    let mut scopes: Vec<&str> =
        (scope.unwrap_or_default()).split_whitespace().filter(|token| !token.is_empty()).collect();
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.is_empty() { None } else { Some(scopes.join(" ")) }
}

/// `mcpOAuthGrantIdentity`.
pub fn mcp_oauth_grant_identity(session: &McpOAuthSession) -> Option<McpOAuthGrantIdentity> {
    if !has_mcp_oauth_session_data(session) {
        return None;
    }
    Some(McpOAuthGrantIdentity {
        authorization_binding: session.authorization_binding.clone(),
        client_id: session.client_information.as_ref().map(|information| information.client_id.clone()),
        grant_id: session.grant_id.clone(),
        scope: normalized_scope(
            session
                .tokens
                .as_ref()
                .and_then(|tokens| tokens.scope.as_deref())
                .filter(|scope| !scope.is_empty())
                .or(session.granted_scope.as_deref()),
        ),
        authorized: session.tokens.is_some(),
        refreshable: session.tokens.as_ref().is_some_and(|tokens| tokens.refresh_token.is_some()),
    })
}

/// `mcpToolCatalogOAuthMarker`: the grant identity (`JSON.stringify` of it) a persisted tool catalog
/// is bound to. A routine token refresh keeps it; signing out, a new grant or scope changes it.
/// `None` without a usable sign-in.
pub fn mcp_tool_catalog_oauth_marker(session: &McpOAuthSession) -> Option<String> {
    let grant = mcp_oauth_grant_identity(session).filter(|grant| grant.authorized)?;
    let text = |value: Option<&String>| value.map_or(Value::Null, |value| Value::from(value.as_str()));
    let mut object = Object::new();
    object.insert("authorizationBinding", text(grant.authorization_binding.as_ref()));
    object.insert("clientId", text(grant.client_id.as_ref()));
    object.insert("grantId", text(grant.grant_id.as_ref()));
    object.insert("scope", text(grant.scope.as_ref()));
    object.insert("authorized", Value::Bool(true));
    object.insert("refreshable", Value::Bool(grant.refreshable));
    Some(aiden_json::to_string(&Value::Object(object)))
}

/// `sameMcpOAuthGrant`.
pub fn same_mcp_oauth_grant(left: &McpOAuthSession, right: &McpOAuthSession) -> bool {
    mcp_oauth_grant_identity(left) == mcp_oauth_grant_identity(right)
}

/// `mcpScopeTokens`: unique scope tokens; quote-only remnants such as `""` are not scopes.
pub fn mcp_scope_tokens(scopes: &[Option<&str>]) -> Vec<String> {
    let joined = scopes.iter().flatten().copied().filter(|scope| !scope.is_empty()).collect::<Vec<_>>().join(" ");
    let mut tokens: Vec<String> = Vec::new();
    for token in joined.split_whitespace().filter(|token| !token.is_empty()) {
        if token.chars().all(|character| character == '"' || character == '\'') {
            continue;
        }
        if !tokens.iter().any(|existing| existing == token) {
            tokens.push(token.to_owned());
        }
    }
    tokens
}

/// `sameMcpOAuthIssuer`: a root issuer's trailing slash is ignored; path issuers stay exact.
pub fn same_mcp_oauth_issuer(left: Option<&str>, right: Option<&str>) -> bool {
    let (Some(left), Some(right)) = (left, right) else { return false };
    if left == right {
        return true;
    }
    fn root_of(value: &str) -> Option<String> {
        let url = Url::parse(value).ok()?;
        let root_path = url.path() == "/" || url.path().is_empty();
        if !(root_path && url.query().is_none() && url.fragment().is_none()) {
            return None;
        }
        // `url.protocol//url.host`: an explicit port stays part of the root issuer.
        let host = url.host_str()?;
        let host = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        Some(format!("{}://{host}", url.scheme()))
    }
    let Some(root) = root_of(left) else { return false };
    root_of(right).as_deref() == Some(root.as_str())
        && [left, right].iter().all(|value| *value == root || *value == format!("{root}/"))
}

/// `MAX_STEP_UP_SERVERS`.
const MAX_STEP_UP_SERVERS: usize = 64;

fn step_up_scopes() -> &'static Mutex<Vec<(String, String)>> {
    static SCOPES: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    SCOPES.get_or_init(|| Mutex::new(Vec::new()))
}

fn step_up_key(service_url: &str) -> Option<String> {
    mcp_authorization_binding(service_url, None, None).ok()
}

/// `recordMcpStepUpScope`: remember a `403 insufficient_scope` challenge for the next interactive
/// authorization.
pub fn record_mcp_step_up_scope(service_url: &str, scope: &str) {
    let Some(key) = step_up_key(service_url) else { return };
    let tokens = mcp_scope_tokens(&[Some(scope)]);
    if tokens.is_empty() {
        return;
    }
    let mut scopes = step_up_scopes().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let existing = scopes.iter().find(|(entry, _)| *entry == key).map(|(_, value)| value.clone()).unwrap_or_default();
    let merged = mcp_scope_tokens(&[Some(&existing), Some(&tokens.join(" "))]).join(" ");
    scopes.retain(|(entry, _)| *entry != key);
    scopes.push((key, merged));
    while scopes.len() > MAX_STEP_UP_SERVERS {
        scopes.remove(0);
    }
}

/// `mcpInteractiveAuthorizationScope`: granted scopes plus any recorded step-up challenge.
pub fn mcp_interactive_authorization_scope(service_url: Option<&str>, granted_scope: Option<&str>) -> Option<String> {
    let recorded = service_url.and_then(step_up_key).and_then(|key| {
        step_up_scopes()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(entry, _)| *entry == key)
            .map(|(_, scope)| scope.clone())
    });
    let joined = mcp_scope_tokens(&[granted_scope, recorded.as_deref()]).join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// `clearMcpStepUpScope`: forget a challenge once an interactive authorization committed.
pub fn clear_mcp_step_up_scope(service_url: Option<&str>) {
    let Some(key) = service_url.and_then(step_up_key) else { return };
    step_up_scopes().lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(entry, _)| *entry != key);
}

/// `sessionAfterTokenInvalidation`: compare-and-delete for tokens the flow gave up on. `None`
/// keeps the stored session (newer tokens a concurrent client saved survive).
pub fn session_after_token_invalidation(
    session: &McpOAuthSession,
    observed: Option<&ObservedTokens>,
    now_ms: f64,
) -> Option<McpOAuthSession> {
    let stored = session.tokens.as_ref()?;
    if let Some(observed) = observed
        && (stored.access_token != observed.access_token || stored.refresh_token != observed.refresh_token)
    {
        return None;
    }
    let mut next = session.clone();
    if let Some(scope) = stored.scope.clone().filter(|scope| !scope.is_empty()) {
        next.granted_scope = Some(scope);
    }
    next.tokens = None;
    next.expires_at = None;
    next.rejected_refresh = stored.refresh_token.as_ref().map(|refresh_token| RejectedRefresh {
        refresh_token_hash: refresh_token_hash(refresh_token),
        grant_id: session.grant_id.clone(),
        at: now_ms,
    });
    Some(next)
}

/// The outcome of a callback URL (`{code}` or `{error}`).
#[derive(Debug, Clone, PartialEq)]
pub enum CallbackResult {
    /// The authorization code.
    Code(String),
    /// The provider's OAuth error.
    Error(McpOAuthCallbackError),
}

/// `McpOAuthCallbackError`: the authorization server redirected back with `error=`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthCallbackError {
    /// The OAuth error code (sanitized).
    pub code: String,
    /// The sanitized `error_description`, if it sent one.
    pub description: Option<String>,
    message: String,
}

impl McpOAuthCallbackError {
    /// Build the error and its one-line message.
    pub fn new(code: &str, description: Option<&str>) -> Self {
        let safe_code = if is_oauth_error_code(code) { code.to_owned() } else { "invalid_response".to_owned() };
        let detail = mcp_oauth_display_text(description, MAX_CALLBACK_DESCRIPTION_CHARS);
        let message = if safe_code == "access_denied" {
            match &detail {
                Some(detail) => format!("Sign-in was denied in the browser: {detail}"),
                None => "Sign-in was denied in the browser.".to_owned(),
            }
        } else {
            match &detail {
                Some(detail) => format!("The authorization server returned “{safe_code}”: {detail}"),
                None => format!("The authorization server returned “{safe_code}”."),
            }
        };
        Self { code: safe_code, description: detail, message }
    }

    /// The line shown to the user.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for McpOAuthCallbackError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for McpOAuthCallbackError {}

fn is_oauth_error_code(code: &str) -> bool {
    (1..=64).contains(&code.chars().count())
        && code.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-'))
}

/// `mcpOAuthDisplayText`: one line, no control characters, bounded.
pub fn mcp_oauth_display_text(value: Option<&str>, maximum: usize) -> Option<String> {
    let value = value?;
    let mut line = String::with_capacity(value.len());
    for character in value.chars() {
        let code = character as u32;
        if code < 32 || (127..=159).contains(&code) {
            line.push(' ');
        } else {
            line.push(character);
        }
    }
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() > maximum {
        let keep: String = line.chars().take(maximum.saturating_sub(1)).collect();
        return Some(format!("{keep}…"));
    }
    Some(line)
}

/// The code-exchange options of a validated callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeExchange {
    /// The authorization code.
    pub authorization_code: String,
    /// The validated response issuer (RFC 9207).
    pub iss: Option<String>,
    /// The scope the browser was actually sent to.
    pub scope: Option<String>,
}

/// `McpOAuthAuthorizationFlow`: per-attempt state, never persisted or shared.
#[derive(Debug, Clone)]
pub struct McpOAuthAuthorizationFlow {
    /// The `state` value bound to this sign-in.
    pub state: String,
    service_url: Option<String>,
    discovery: Option<DiscoveryState>,
    expected_issuer: Option<String>,
    issuer_required: bool,
    started: bool,
    consumed: bool,
    /// The scope the browser was sent to.
    pub requested_scope: Option<String>,
    /// The `iss` to hand the code exchange.
    pub response_issuer: Option<String>,
}

impl McpOAuthAuthorizationFlow {
    /// A flow with a fresh random state (twice a UUID v4, hex).
    pub fn new(service_url: Option<&str>, ids: &dyn IdSource) -> Self {
        let state =
            format!("{}{}", ids.uuid().replace('-', "").to_lowercase(), ids.uuid().replace('-', "").to_lowercase());
        Self::with_state(service_url, state)
    }

    /// A flow with `state` (tests).
    pub fn with_state(service_url: Option<&str>, state: impl Into<String>) -> Self {
        Self {
            state: state.into(),
            service_url: service_url.map(str::to_owned),
            discovery: None,
            expected_issuer: None,
            issuer_required: false,
            started: false,
            consumed: false,
            requested_scope: None,
            response_issuer: None,
        }
    }

    fn service(&self) -> Option<&str> {
        self.service_url.as_deref()
    }

    /// `saveDiscovery`: trust a discovered state, after checking every endpoint it names.
    pub fn save_discovery(&mut self, state: &DiscoveryState) -> Result<(), String> {
        parse_mcp_oauth_endpoint_url(&state.authorization_server_url, self.service())?;
        if let Some(url) = &state.resource_metadata_url {
            parse_mcp_oauth_endpoint_url(url, self.service())?;
        }
        if let Some(resource) = &state.resource_metadata {
            for server in &resource.authorization_servers {
                parse_mcp_oauth_endpoint_url(server, self.service())?;
            }
        }
        if let Some(metadata) = &state.authorization_server_metadata {
            for endpoint in [
                Some(metadata.issuer.as_str()),
                Some(metadata.authorization_endpoint.as_str()),
                Some(metadata.token_endpoint.as_str()),
                metadata.registration_endpoint.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                parse_mcp_oauth_endpoint_url(endpoint, self.service())?;
            }
            if !same_mcp_oauth_issuer(Some(&metadata.issuer), Some(&state.authorization_server_url)) {
                return Err("OAuth metadata issuer does not match the selected authorization server.".to_owned());
            }
        }
        self.discovery = Some(state.clone());
        Ok(())
    }

    /// `discoveryState`.
    pub fn discovery_state(&self) -> Option<DiscoveryState> {
        self.discovery.clone()
    }

    /// `clearDiscovery`.
    pub fn clear_discovery(&mut self) {
        self.discovery = None;
    }

    /// `authorizationUrl`: bind the browser URL to this sign-in and merge scopes.
    pub fn authorization_url(&mut self, url: &Url, granted_scope: Option<&str>) -> Result<Url, String> {
        let state = url.query_pairs().find(|(name, _)| name == "state").map(|(_, value)| value.into_owned());
        if state.as_deref() != Some(self.state.as_str()) {
            return Err("MCP OAuth state was not bound to this sign-in.".to_owned());
        }
        parse_mcp_oauth_endpoint_url(url.as_str(), self.service())?;
        let current_scope = url.query_pairs().find(|(name, _)| name == "scope").map(|(_, value)| value.into_owned());
        let scopes = mcp_scope_tokens(&[granted_scope, current_scope.as_deref()]);
        self.requested_scope = (!scopes.is_empty()).then(|| scopes.join(" "));
        let mut result = url.clone();
        let mut pairs: Vec<(String, String)> = result
            .query_pairs()
            .filter(|(name, _)| name != "scope")
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        if let Some(scope) = &self.requested_scope {
            pairs.push(("scope".to_owned(), scope.clone()));
        }
        if scopes.iter().any(|scope| scope == "offline_access") && !pairs.iter().any(|(name, _)| name == "prompt") {
            pairs.push(("prompt".to_owned(), "consent".to_owned()));
        }
        result.set_query(None);
        {
            let mut query = result.query_pairs_mut();
            for (name, value) in &pairs {
                query.append_pair(name, value);
            }
        }
        parse_mcp_oauth_endpoint_url(result.as_str(), self.service())?;
        let metadata = self.discovery.as_ref().and_then(|state| state.authorization_server_metadata.as_ref());
        self.expected_issuer = metadata
            .map(|metadata| metadata.issuer.clone())
            .or_else(|| self.discovery.as_ref().map(|state| state.authorization_server_url.clone()));
        self.issuer_required = metadata.is_some_and(|metadata| metadata.requires_authorization_response_iss());
        self.started = true;
        Ok(result)
    }

    /// `codeExchange`: the options for exchanging this sign-in's code.
    pub fn code_exchange(&self, code: &str) -> CodeExchange {
        CodeExchange {
            authorization_code: code.to_owned(),
            iss: self.response_issuer.clone(),
            scope: self.requested_scope.clone(),
        }
    }

    /// `callback`: validate a redirect, consuming this sign-in exactly once.
    pub fn callback(&mut self, url: &Url) -> Result<CallbackResult, String> {
        let states: Vec<String> =
            url.query_pairs().filter(|(name, _)| name == "state").map(|(_, value)| value.into_owned()).collect();
        if !self.started || self.consumed || states.len() != 1 || states[0] != self.state {
            return Err("Invalid OAuth callback state.".to_owned());
        }
        let issuers: Vec<String> =
            url.query_pairs().filter(|(name, _)| name == "iss").map(|(_, value)| value.into_owned()).collect();
        if issuers.len() > 1
            || (self.issuer_required && issuers.len() != 1)
            || (issuers.len() == 1 && !same_mcp_oauth_issuer(Some(&issuers[0]), self.expected_issuer.as_deref()))
        {
            return Err("Invalid OAuth callback issuer.".to_owned());
        }
        let codes: Vec<String> =
            url.query_pairs().filter(|(name, _)| name == "code").map(|(_, value)| value.into_owned()).collect();
        let errors: Vec<String> =
            url.query_pairs().filter(|(name, _)| name == "error").map(|(_, value)| value.into_owned()).collect();
        if codes.len() + errors.len() != 1
            || codes.first().is_none_or(|code| code.is_empty()) && errors.first().is_none_or(|error| error.is_empty())
        {
            return Err("Invalid OAuth callback result.".to_owned());
        }
        self.consumed = true;
        self.response_issuer = (issuers.len() == 1)
            .then(|| {
                self.discovery
                    .as_ref()
                    .and_then(|state| state.authorization_server_metadata.as_ref())
                    .map(|metadata| metadata.issuer.clone())
            })
            .flatten();
        if let Some(error) = errors.first() {
            let description =
                url.query_pairs().find(|(name, _)| name == "error_description").map(|(_, value)| value.into_owned());
            return Ok(CallbackResult::Error(McpOAuthCallbackError::new(error, description.as_deref())));
        }
        Ok(CallbackResult::Code(codes.first().cloned().unwrap_or_default()))
    }
}

/// `hasMcpOAuthSessionData`.
pub fn has_mcp_oauth_session_data(session: &McpOAuthSession) -> bool {
    session.authorization_binding.is_some()
        || session.client_information.is_some()
        || session.tokens.is_some()
        || session.code_verifier.is_some()
}

/// `McpOAuthSignInState`: what Settings shows for a server's stored browser sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOAuthSignInState {
    /// Tokens are stored for the server's current binding.
    pub authorized: bool,
    /// A sign-in for the current binding lost its tokens.
    pub needs_sign_in: bool,
    /// Anything is stored for the server.
    pub has_session: bool,
}

/// `mcpOAuthSignInState`.
pub fn mcp_oauth_sign_in_state(session: &McpOAuthSession, binding: Option<&str>) -> McpOAuthSignInState {
    let has_session = has_mcp_oauth_session_data(session);
    if binding.is_none_or(|binding| !session_matches_mcp_binding(session, binding)) {
        return McpOAuthSignInState { authorized: false, needs_sign_in: false, has_session };
    }
    let authorized = session.tokens.is_some();
    McpOAuthSignInState {
        authorized,
        needs_sign_in: !authorized && (session.grant_id.is_some() || session.granted_scope.is_some()),
        has_session,
    }
}

/// `McpOAuthSessionTransaction`: keep an interactive replacement private until it commits.
#[derive(Debug, Clone)]
pub struct McpOAuthSessionTransaction {
    session: McpOAuthSession,
}

impl McpOAuthSessionTransaction {
    /// Start from `initial`.
    pub fn new(initial: McpOAuthSession) -> Self {
        Self { session: initial }
    }

    /// A copy of the current session.
    pub fn read(&self) -> McpOAuthSession {
        self.session.clone()
    }

    /// Replace the current session.
    pub fn replace(&mut self, session: McpOAuthSession) {
        self.session = session;
    }
}
