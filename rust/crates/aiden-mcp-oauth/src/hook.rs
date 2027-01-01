//! `main/services/mcp-remote-transport.ts`'s OAuth wiring: the provider the Streamable HTTP
//! transport asks for its bearer token (and for recovery after a 401 or a step-up 403), and the
//! production MCP connection a sign-in probes and verifies over.
//!
//! `aiden-mcp` owns the transport and its `HttpAuthProvider` trait; this module is the only place
//! that connects the two crates, so `aiden-mcp` carries no OAuth dependency.

use std::sync::Arc;
use std::time::Duration;

use aiden_mcp::fetch_policy::{McpFetchPolicy, McpFetchPolicyOptions, SystemFetch};
use aiden_mcp::http_transport::{AuthChallenge, HttpAuthProvider, McpHttpTransport};
use aiden_mcp::rpc::{McpClient, McpError, Transport};
use aiden_mcp::server::McpServer;

use crate::metadata::ProtectedResourceMetadata;
use crate::provider::{
    BackgroundAuthError, McpOAuthConnectionPorts, McpOAuthProvider, McpOAuthSignInRequiredError, ProbeOutcome,
};
use crate::session::{OAuthTokens, mcp_scope_tokens};
use crate::urls::parse_mcp_oauth_endpoint_url;

/// `VERIFY_TIMEOUT_MS`.
const VERIFY_TIMEOUT_MS: u64 = 30_000;

fn sign_in_required(status: Option<u16>) -> McpError {
    McpError::auth_required(status).with_message(McpOAuthSignInRequiredError.to_string())
}

fn background_failure(error: BackgroundAuthError, status: Option<u16>) -> McpError {
    match error {
        BackgroundAuthError::SignInRequired(_) => sign_in_required(status),
        BackgroundAuthError::RefreshUnavailable(error) => McpError::io(error.to_string())
            .with_class("McpOAuthRefreshUnavailableError")
            .with_status(status.unwrap_or(503)),
        BackgroundAuthError::Other(message) => McpError::io(message),
    }
}

/// `adaptRemoteOAuthProvider`: the transport's OAuth provider over one connection's
/// [`McpOAuthProvider`]. `token` also renews a stored token that is about to expire (the provider
/// does that in background mode), and `on_unauthorized` refreshes the grant or reports the
/// sign-in the person must perform.
pub struct McpOAuthAuthProvider {
    provider: Arc<McpOAuthProvider>,
    /// The token an early refresh failed for transiently; it is sent until a 401 decides.
    early_refresh_failed_for: std::sync::Mutex<Option<String>>,
    /// The refresh this transport's requests share (`refreshing`).
    refreshing: std::sync::Mutex<Option<Arc<InFlightRefresh>>>,
}

/// One shared refresh: every request on the transport that needs it waits for its outcome.
#[derive(Default)]
struct InFlightRefresh {
    outcome: std::sync::Mutex<Option<Result<(), McpError>>>,
    settled: std::sync::Condvar,
}

impl InFlightRefresh {
    fn wait(&self) -> Result<(), McpError> {
        let mut outcome = self.outcome.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(outcome) = outcome.as_ref() {
                return outcome.clone();
            }
            outcome = self.settled.wait(outcome).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn settle(&self, result: Result<(), McpError>) {
        *self.outcome.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
        self.settled.notify_all();
    }
}

impl std::fmt::Debug for McpOAuthAuthProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpOAuthAuthProvider").finish_non_exhaustive()
    }
}

impl McpOAuthAuthProvider {
    /// The auth provider for `provider`.
    pub fn new(provider: Arc<McpOAuthProvider>) -> Self {
        Self {
            provider,
            early_refresh_failed_for: std::sync::Mutex::new(None),
            refreshing: std::sync::Mutex::new(None),
        }
    }

    /// `refresh(staleToken)`: requests on this transport share one refresh; other clients of the
    /// same grant wait on its refresh lock, then find the tokens its holder saved and use them.
    fn refresh(&self, challenge: &AuthChallenge, resource_metadata_url: Option<&str>) -> Result<(), McpError> {
        let (flight, owner) = {
            let mut slot = self.refreshing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match slot.as_ref() {
                Some(flight) => (Arc::clone(flight), false),
                None => {
                    let flight = Arc::new(InFlightRefresh::default());
                    *slot = Some(Arc::clone(&flight));
                    (flight, true)
                }
            }
        };
        if !owner {
            return flight.wait();
        }
        let result = self
            .provider
            .refresh_stale(challenge.token.as_deref(), resource_metadata_url)
            .map_err(|error| background_failure(error, Some(challenge.status)));
        *self.refreshing.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        flight.settle(result.clone());
        result
    }

    /// `await refreshing?.catch(() => undefined)`: a request waits for the transport's pending
    /// refresh, so it is sent once, with the refreshed token.
    fn wait_for_refresh(&self) {
        let flight = self.refreshing.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let Some(flight) = flight {
            drop(flight.wait());
        }
    }
}

impl HttpAuthProvider for McpOAuthAuthProvider {
    fn token(&self) -> Result<Option<String>, McpError> {
        self.wait_for_refresh();
        let failed = self.early_refresh_failed_for.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let Some(failed) = failed {
            // One attempt for the connection, not one per request: send this token until a 401.
            if let Ok(Some(current)) = self.provider.stored_access_token()
                && current == failed
            {
                return Ok(Some(current));
            }
            *self.early_refresh_failed_for.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
        match self.provider.tokens() {
            Ok(Some(tokens)) => Ok(Some(tokens.access_token)),
            Ok(None) => Ok(None),
            Err(error @ BackgroundAuthError::RefreshUnavailable(_)) => {
                // A transient failure: the token is still valid for a moment, so send it and let
                // a 401 decide what happens next.
                let stored = self.provider.stored_access_token().map_err(|error| background_failure(error, None))?;
                *self.early_refresh_failed_for.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    stored.clone();
                let _ = error;
                Ok(stored)
            }
            Err(error) => Err(background_failure(error, None)),
        }
    }

    fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError> {
        let named = SignInChallenge::from_header(challenge.www_authenticate.as_deref(), &challenge.service_url)?;
        if challenge.status == 403 {
            // A step-up keeps the stored tokens; the next interactive authorization asks for the
            // recorded scope (`recordMcpStepUpScope` did that in the fetch policy).
            return Err(sign_in_required(Some(403)));
        }
        *self.early_refresh_failed_for.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.refresh(challenge, named.resource_metadata_url.as_deref())
    }
}

/// `parseWwwAuthenticate(header).resourceMetadataUrl`: where a 401 says the protected-resource
/// metadata is.
pub fn challenge_resource_metadata_url(header: &str) -> Option<String> {
    challenge_parameter(header, "resource_metadata").filter(|url| url::Url::parse(url).is_ok())
}

/// What a server's refusal says about how to sign in (`parseWwwAuthenticate`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignInChallenge {
    /// Where the protected-resource metadata is.
    pub resource_metadata_url: Option<String>,
    /// The scope the server asks for. It goes before the scopes its metadata lists.
    pub scope: Option<String>,
}

impl SignInChallenge {
    /// The challenge in a `www-authenticate` header of `service_url`.
    ///
    /// # Errors
    /// Returns an error when it names a metadata address that is not safe to ask.
    pub fn from_header(header: Option<&str>, service_url: &str) -> Result<Self, McpError> {
        let Some(header) = header else { return Ok(Self::default()) };
        validate_challenge_resource_metadata(header, service_url)?;
        Ok(Self {
            resource_metadata_url: challenge_resource_metadata_url(header),
            scope: challenge_parameter(header, "scope"),
        })
    }

    /// The scope a sign-in asks for before the granted ones: the refusal's own, or, without one, all
    /// that the server's metadata lists (`options.scope || scopes_supported` in Pi's `runFlow`).
    pub fn wanted_scope(&self, metadata: Option<&ProtectedResourceMetadata>) -> Option<String> {
        let listed = metadata.and_then(|metadata| metadata.scopes_supported.as_ref()).map(|scopes| scopes.join(" "));
        [&self.scope, &listed]
            .into_iter()
            .map(|scope| mcp_scope_tokens(&[scope.as_deref()]).join(" "))
            .find(|scope| !scope.is_empty())
    }
}

/// `validateChallengeResourceMetadata`: an untrusted `resource_metadata` URL fails closed before
/// any discovery, with the sanitized URL in the message (`OAuthInsecureEndpointError`).
fn validate_challenge_resource_metadata(header: &str, service_url: &str) -> Result<(), McpError> {
    let Some(raw) = challenge_parameter(header, "resource_metadata") else { return Ok(()) };
    parse_mcp_oauth_endpoint_url(&raw, Some(service_url)).map(|_| ()).map_err(|cause| {
        // The words of Pi's `OAuthInsecureEndpointError`.
        let endpoint = sanitized_endpoint_text(&raw);
        McpError::io(format!("Refusing to send OAuth credentials to non-HTTPS endpoint {endpoint}"))
            .with_class("OAuthInsecureEndpointError")
            .with_cause(McpError::io(cause))
    })
}

/// `sanitizedEndpointText`: drop credentials and the fragment; never echo the raw header.
fn sanitized_endpoint_text(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut url) => {
            url.set_username("").ok();
            url.set_password(None).ok();
            url.set_fragment(None);
            url.as_str().to_owned()
        }
        Err(_) => "[invalid resource_metadata URL]".to_owned(),
    }
}

/// `challengeField`: `name="value"` or `name=value` inside a Bearer/DPoP challenge.
fn challenge_parameter(header: &str, name: &str) -> Option<String> {
    let lowercase = header.to_ascii_lowercase();
    let scheme = lowercase.split_whitespace().next().unwrap_or_default();
    if scheme != "bearer" && scheme != "dpop" {
        return None;
    }
    let mut search_from = 0;
    while let Some(index) = lowercase[search_from..].find(name) {
        let start = search_from + index;
        let boundary = start == 0 || {
            let previous = lowercase.as_bytes()[start - 1];
            matches!(previous, b' ' | b'\t' | b',')
        };
        let after = start + name.len();
        if boundary && lowercase.as_bytes().get(after) == Some(&b'=') {
            let rest = &header[after + 1..];
            if let Some(quoted) = rest.strip_prefix('"') {
                return quoted.find('"').map(|end| quoted[..end].to_owned()).filter(|value| !value.is_empty());
            }
            let value: String = rest.chars().take_while(|ch| !ch.is_whitespace() && *ch != ',').collect();
            return (!value.is_empty()).then_some(value);
        }
        search_from = after;
    }
    None
}

/// No token: the probe of a sign-in, which keeps what the server's refusal says.
#[derive(Default)]
struct ProbeAuth(std::sync::Mutex<Option<AuthChallenge>>);

impl HttpAuthProvider for ProbeAuth {
    fn token(&self) -> Result<Option<String>, McpError> {
        Ok(None)
    }

    fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError> {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(challenge.clone());
        Err(sign_in_required(Some(challenge.status)))
    }
}

/// A provider that always hands out one bearer token (the sign-in's verification connection).
struct StaticToken(Option<String>);

impl HttpAuthProvider for StaticToken {
    fn token(&self) -> Result<Option<String>, McpError> {
        Ok(self.0.clone())
    }

    fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError> {
        Err(sign_in_required(Some(challenge.status)))
    }
}

/// The remote transport's fetch policy for an OAuth server (`createMcpFetchPolicy`): the server's
/// headers stay on its origin, and a `403 insufficient_scope` challenge records the step-up scope
/// the next interactive authorization asks for (`recordMcpStepUpScope`).
pub fn mcp_oauth_fetch_policy(server: &McpServer, service_url: &str) -> Result<Arc<McpFetchPolicy>, McpError> {
    mcp_oauth_fetch_policy_over(server, service_url, SystemFetch::new())
}

/// [`mcp_oauth_fetch_policy`] over an injected fetch (tests use loopback and scripted fakes).
pub fn mcp_oauth_fetch_policy_over(
    server: &McpServer,
    service_url: &str,
    fetch: Arc<dyn aiden_mcp::fetch_policy::McpFetch>,
) -> Result<Arc<McpFetchPolicy>, McpError> {
    McpFetchPolicy::new(mcp_oauth_fetch_policy_options(server, service_url, fetch))
}

/// The options [`mcp_oauth_fetch_policy`] builds, for a caller that adds its own `is_current`.
pub fn mcp_oauth_fetch_policy_options(
    server: &McpServer,
    service_url: &str,
    fetch: Arc<dyn aiden_mcp::fetch_policy::McpFetch>,
) -> McpFetchPolicyOptions {
    let mut options = McpFetchPolicyOptions::new(service_url, fetch);
    options.service_headers = aiden_mcp::fetch_policy::FetchHeaders::from_pairs(
        server.headers.iter().map(|(name, value)| (name.clone(), value.clone())),
    );
    let recorded_for = service_url.to_owned();
    options.step_up_scope =
        Some(Arc::new(move |scope: &str| crate::session::record_mcp_step_up_scope(&recorded_for, scope)));
    options
}

fn policy_for(server: &McpServer, service_url: &str) -> Result<Arc<McpFetchPolicy>, String> {
    mcp_oauth_fetch_policy(server, service_url).map_err(|error| error.to_string())
}

fn connect(
    server: &McpServer,
    service_url: &str,
    auth: Option<Arc<dyn HttpAuthProvider>>,
    timeout: Duration,
) -> Result<(), McpError> {
    let policy = policy_for(server, service_url).map_err(McpError::io)?;
    let transport = match auth {
        Some(auth) => McpHttpTransport::with_auth(service_url, policy, auth),
        None => McpHttpTransport::new(service_url, policy),
    };
    let client = Arc::new(McpClient::new("aiden-agent", "1"));
    let outcome = crate::rt::block_on(async {
        match tokio::time::timeout(timeout, async {
            client.connect(transport.clone()).await?;
            client.close().await
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(McpError::timeout(timeout.as_millis() as u64)),
        }
    });
    // The transport is not closeable until the handshake settles; close again at that boundary.
    drop(crate::rt::block_on(transport.close()));
    outcome
}

/// Whether a failed check means the server refused the credentials (`isMcpOAuthRejection`).
fn is_rejection(error: &McpError) -> bool {
    match error.class_name() {
        "McpAuthRequiredError" | "McpOAuthSignInRequiredError" | "McpOAuthVerificationRejectedError" => true,
        "McpHttpError" => matches!(error.status(), Some(401 | 403)),
        _ => false,
    }
}

/// The production MCP connection a sign-in probes and verifies (`connect(probe)` /
/// `connect(verifier)` in `mcp-oauth-provider-core.ts`) over the OAuth-wired HTTP transport.
#[derive(Debug, Default)]
pub struct McpHttpConnectionPorts;

impl McpHttpConnectionPorts {
    /// The real connection.
    pub fn new() -> Self {
        Self
    }

    fn connect_with(
        &self,
        server: &McpServer,
        auth: Option<Arc<dyn HttpAuthProvider>>,
        timeout: Duration,
    ) -> ProbeOutcome {
        let Some(service_url) = server.url.clone() else {
            return ProbeOutcome::Unavailable("This MCP server needs a URL.".to_owned());
        };
        match connect(server, &service_url, auth, timeout) {
            Ok(()) => ProbeOutcome::Authorized,
            Err(error) if error.class_name() == "McpAuthRequiredError" => {
                ProbeOutcome::SignInRequired(SignInChallenge::default())
            }
            Err(error) if is_rejection(&error) => ProbeOutcome::Rejected(error.message().to_owned()),
            Err(error) => ProbeOutcome::Unavailable(error.message().to_owned()),
        }
    }
}

impl McpOAuthConnectionPorts for McpHttpConnectionPorts {
    fn probe(&self, server: &McpServer) -> ProbeOutcome {
        // The TS probe connects with the interactive provider, whose 401 starts the sign-in. The
        // Rust sign-in does discovery itself, with what that 401 names.
        let auth = Arc::new(ProbeAuth::default());
        let outcome = self.connect_with(server, Some(Arc::clone(&auth) as _), Duration::from_secs(30));
        if !matches!(outcome, ProbeOutcome::Authorized | ProbeOutcome::SignInRequired(_)) {
            return outcome;
        }
        let refusal = auth.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        let challenge = refusal.map_or_else(
            || Ok(SignInChallenge::default()),
            |refusal| SignInChallenge::from_header(refusal.www_authenticate.as_deref(), &refusal.service_url),
        );
        match challenge {
            Ok(challenge) => ProbeOutcome::SignInRequired(challenge),
            Err(error) => ProbeOutcome::Rejected(error.message().to_owned()),
        }
    }

    fn verify(&self, server: &McpServer, tokens: &OAuthTokens) -> ProbeOutcome {
        self.connect_with(
            server,
            Some(Arc::new(StaticToken(Some(tokens.access_token.clone())))),
            Duration::from_millis(VERIFY_TIMEOUT_MS),
        )
    }

    fn verify_with(&self, server: &McpServer, tokens: &OAuthTokens, provider: Arc<McpOAuthProvider>) -> ProbeOutcome {
        let _ = tokens;
        let auth: Arc<dyn HttpAuthProvider> = Arc::new(McpOAuthAuthProvider::new(provider));
        self.connect_with(server, Some(auth), Duration::from_millis(VERIFY_TIMEOUT_MS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_challenge_resource_metadata_url_must_be_trusted_before_discovery() {
        let trusted = validate_challenge_resource_metadata(
            "Bearer resource_metadata=\"https://login.example.test/.well-known/oauth-protected-resource\"",
            "https://mcp.example.test/mcp",
        );
        assert!(trusted.is_ok(), "{trusted:?}");
        let error = validate_challenge_resource_metadata(
            "Bearer resource_metadata=\"http://127.0.0.1:9999/.well-known/oauth-protected-resource\"",
            "https://mcp.example.test/mcp",
        )
        .expect_err("loopback is not a remote OAuth endpoint");
        assert_eq!(error.class_name(), "OAuthInsecureEndpointError");
        assert!(error.message().contains("http://127.0.0.1:9999/"), "{}", error.message());
    }

    #[test]
    fn a_challenge_without_resource_metadata_has_nothing_to_validate() {
        validate_challenge_resource_metadata("Bearer error=\"insufficient_scope\"", "https://mcp.example.test/mcp")
            .expect("no resource_metadata");
    }

    #[test]
    fn another_scheme_is_not_a_bearer_challenge() {
        assert_eq!(challenge_parameter("Basic resource_metadata=\"x\"", "resource_metadata"), None);
        assert_eq!(
            challenge_parameter("Bearer error=\"insufficient_scope\", scope=\"a b\"", "scope").as_deref(),
            Some("a b")
        );
    }
}
