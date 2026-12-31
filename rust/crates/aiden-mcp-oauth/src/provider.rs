//! `main/services/mcp-oauth-provider-core.ts`: Aiden's OAuth provider and the attended sign-in.
//!
//! The provider reads and writes the encrypted session store under an operation generation, so a
//! superseded sign-in can never publish. Background connections only use stored tokens and may
//! refresh them; an attended sign-in works on a private transaction and commits once the tokens
//! exist and the connection check passed. The MCP connection itself is an injected port: OAuth
//! owns the protocol, the MCP client owns MCP.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, IdSource};
use aiden_json::Value;
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server};
use aiden_mcp::secret_groups::{McpServerSecretScope, replace_mcp_server_oauth_secrets};
use aiden_mcp::server::{McpServer, McpTransport, mcp_oauth_metadata_url_for_server};
use aiden_shared::redaction::redact_diagnostic_text;
use url::Url;

use crate::client::{
    CodeExchangeRequest, DiscoveryOptions, ExplainedMcpOAuthFailure, FailureKind, McpOAuthClientMetadata,
    McpOAuthFailure, Pkce, discover_mcp_oauth, exchange_code, explain_mcp_oauth_failure, is_loopback_oauth_host,
    refresh_tokens, register_client, select_resource,
};
use crate::hook::SignInChallenge;
use crate::http::HttpClient;
use crate::identity::{McpOAuthClientIdentity, mcp_oauth_binding_for_server, mcp_oauth_client_identity};
use crate::loopback::{
    LoopbackCallback, McpOAuthCallbackPage, McpOAuthLoopback, McpOAuthLoopbackOptions, start_mcp_oauth_loopback,
};
use crate::metadata::{AuthorizationServerMetadata, DiscoveryState};
use crate::operation::{McpOAuthGeneration, McpOAuthOperation, McpOAuthOperationGate};
pub use crate::renewals::RefreshLocks;
use crate::session::{
    CallbackResult, ClientInformation, McpOAuthAuthorizationFlow, McpOAuthSession, McpOAuthSessionTransaction,
    McpOAuthSignInState, OAuthTokens, ObservedTokens, has_mcp_oauth_session_data, mcp_interactive_authorization_scope,
    mcp_oauth_display_text, mcp_oauth_sign_in_state, session_after_token_invalidation,
    session_for_mcp_authorization_attempt, session_matches_mcp_binding, session_with_mcp_client_information,
    session_with_refreshed_mcp_tokens, session_with_saved_mcp_tokens, usable_mcp_client_information,
};
use crate::signal::{AbortReason, AbortSignal};
use crate::store::{McpOAuthSessionStore, McpOAuthStoreError};
use crate::urls::{McpOAuthLoopbackHost, parse_mcp_oauth_endpoint_url};

/// The fixed loopback settings of a sign-in.
#[derive(Debug, Clone)]
pub struct McpOAuthLoopbackConfig {
    /// The fixed port, or `0` for a system-chosen one (tests).
    pub port: u16,
    /// The redirect URI (port `0` is replaced by the bound one).
    pub redirect_uri: String,
    /// How long a sign-in may wait in the browser.
    pub timeout: Duration,
    /// The interface to bind (`127.0.0.1`).
    pub host: String,
}

impl Default for McpOAuthLoopbackConfig {
    fn default() -> Self {
        Self {
            port: crate::urls::MCP_OAUTH_LOOPBACK_PORT,
            redirect_uri: crate::urls::mcp_oauth_redirect_uri(),
            timeout: Duration::from_secs(5 * 60),
            host: "127.0.0.1".to_owned(),
        }
    }
}

/// The live sign-in health Settings shows.
pub trait McpOAuthStatusSink: Send + Sync {
    /// A refresh proved the stored sign-in works again.
    fn clear_auth_failure(&self, server_id: &str);

    /// The server rejected the stored credentials.
    fn auth_failure(&self, server_id: &str, reason: AuthFailureReason);

    /// A background connection needs the person to sign in.
    fn background_sign_in_required(&self, server_id: &str, had_stored_sign_in: bool);
}

/// Why a stored sign-in failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailureReason {
    /// The tokens were rejected (`invalid_grant`).
    InvalidGrant,
    /// The server needs a new sign-in.
    NeedsSignIn,
}

/// A status sink that records nothing.
#[derive(Debug, Default)]
pub struct NoopStatusSink;

impl McpOAuthStatusSink for NoopStatusSink {
    fn clear_auth_failure(&self, _server_id: &str) {}

    fn auth_failure(&self, _server_id: &str, _reason: AuthFailureReason) {}

    fn background_sign_in_required(&self, _server_id: &str, _had_stored_sign_in: bool) {}
}

/// The outcome of one MCP connection attempt (the injected MCP client's answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The connection worked.
    Authorized,
    /// The server wants a browser sign-in (a 401 challenge), and what it says about it.
    SignInRequired(SignInChallenge),
    /// The server refused the credentials.
    Rejected(String),
    /// The server could not be reached or answered with a server error.
    Unavailable(String),
}

/// The MCP connection the sign-in probes and verifies.
pub trait McpOAuthConnectionPorts: Send + Sync {
    /// Connect without tokens, as the first step of a sign-in.
    fn probe(&self, server: &McpServer) -> ProbeOutcome;

    /// Connect with the tokens the sign-in just received.
    fn verify(&self, server: &McpServer, tokens: &OAuthTokens) -> ProbeOutcome;

    /// Verify with the sign-in's own provider, so a rejected token may be refreshed once (`providerFor("verify")`).
    /// The default keeps the simpler connection.
    fn verify_with(&self, server: &McpServer, tokens: &OAuthTokens, provider: Arc<McpOAuthProvider>) -> ProbeOutcome {
        let _ = provider;
        self.verify(server, tokens)
    }
}

/// The default port: the MCP client always asks for a sign-in and accepts any issued tokens.
#[derive(Debug, Default)]
pub struct NoConnectionPorts;

impl McpOAuthConnectionPorts for NoConnectionPorts {
    fn probe(&self, _server: &McpServer) -> ProbeOutcome {
        ProbeOutcome::SignInRequired(SignInChallenge::default())
    }

    fn verify(&self, _server: &McpServer, _tokens: &OAuthTokens) -> ProbeOutcome {
        ProbeOutcome::Authorized
    }
}

/// Opens the system browser (or the test's fake).
pub type OpenBrowser = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Observes every token before it is used or persisted (`observeTokens`: a child's redactor).
pub type TokenObserver = Arc<dyn Fn(&OAuthTokens) + Send + Sync>;

/// Fences configuration leases around a credential publication.
pub type Publish = Arc<
    dyn Fn(&str, &mut dyn FnMut() -> Result<(), McpOAuthStoreError>) -> Result<(), McpOAuthStoreError> + Send + Sync,
>;

/// Everything the provider needs from the app (`McpOAuthRuntime`).
pub struct McpOAuthRuntime {
    /// The encrypted session store.
    pub store: Arc<dyn McpOAuthSessionStore>,
    /// OAuth generations per server.
    pub gate: Arc<McpOAuthOperationGate>,
    /// Live sign-in status.
    pub status: Arc<dyn McpOAuthStatusSink>,
    /// HTTP for discovery, registration, exchange and refresh.
    pub http: Arc<dyn HttpClient>,
    /// Ids (state, grant ids).
    pub ids: Arc<dyn IdSource>,
    /// Time.
    pub clock: Arc<dyn Clock>,
    /// Open the system browser (or the test's fake).
    pub open_browser: OpenBrowser,
    /// The MCP connection used to probe and verify a sign-in.
    pub connection: Arc<dyn McpOAuthConnectionPorts>,
    /// MCP `clientInfo.version`.
    pub client_version: String,
    /// Loopback settings.
    pub loopback: McpOAuthLoopbackConfig,
    /// Aiden's Client ID Metadata Document URL, when one is hosted.
    pub client_metadata_url: Option<String>,
    /// This process's refresh locks.
    pub refresh_locks: Arc<RefreshLocks>,
    /// Fence configuration leases around a credential publication.
    #[allow(clippy::type_complexity, reason = "one injected publication fence")]
    pub publish: Publish,
}

impl std::fmt::Debug for McpOAuthRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpOAuthRuntime").field("client_version", &self.client_version).finish_non_exhaustive()
    }
}

impl McpOAuthRuntime {
    fn now_ms(&self) -> f64 {
        self.clock.now_ms() as f64
    }
}

/// Why a background connection needs the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthSignInRequiredError;

impl std::fmt::Display for McpOAuthSignInRequiredError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(
            "This MCP server needs sign-in. Open Settings → Skills & Connectors → Connectors and click Authorize.",
        )
    }
}

/// Stored tokens could not be refreshed right now; the sign-in is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthRefreshUnavailableError {
    /// The underlying failure's line.
    pub cause: String,
}

impl McpOAuthRefreshUnavailableError {
    /// Build it from `cause`.
    pub fn new(cause: impl AsRef<str>) -> Self {
        Self { cause: cause.as_ref().trim_end_matches('.').to_owned() }
    }
}

impl std::fmt::Display for McpOAuthRefreshUnavailableError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Couldn’t renew the sign-in for this MCP server right now ({}). Aiden will try again on the next connection.",
            self.cause
        )
    }
}

/// The tokens a sign-in just received were rejected while verifying them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthVerificationRejectedError;

impl std::fmt::Display for McpOAuthVerificationRejectedError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("The MCP server did not accept the new sign-in. Try Authorize again.")
    }
}

/// `McpOAuthProviderMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpOAuthProviderMode {
    /// Chat turns, status checks, child agents: stored tokens only.
    Background,
    /// Settings → Authorize.
    Interactive,
    /// The check right after an attended sign-in; never redirects.
    Verify,
}

/// What a provider's fence is: a background snapshot or an interactive operation.
#[derive(Debug, Clone)]
enum ProviderGuard {
    Generation(McpOAuthGeneration),
    Operation(McpOAuthOperation),
}

/// Why a background connection failed.
#[derive(Debug, Clone, PartialEq)]
pub enum BackgroundAuthError {
    /// The person must sign in.
    SignInRequired(McpOAuthSignInRequiredError),
    /// The token endpoint is unavailable; try again on the next connection.
    RefreshUnavailable(McpOAuthRefreshUnavailableError),
    /// Anything else.
    Other(String),
}

impl std::fmt::Display for BackgroundAuthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignInRequired(error) => error.fmt(formatter),
            Self::RefreshUnavailable(error) => error.fmt(formatter),
            Self::Other(message) => formatter.write_str(message),
        }
    }
}

/// `AidenMcpOAuthProvider`: one connection's OAuth provider.
pub struct McpOAuthProvider {
    runtime: Arc<McpOAuthRuntime>,
    server: Option<McpServer>,
    server_id: String,
    binding: String,
    guard: ProviderGuard,
    mode: McpOAuthProviderMode,
    identity: McpOAuthClientIdentity,
    transaction: Option<Arc<Mutex<McpOAuthSessionTransaction>>>,
    authorization: Arc<Mutex<McpOAuthAuthorizationFlow>>,
    redirect_uri: String,
    is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    last_tokens: Mutex<Option<ObservedTokens>>,
    refresh_due_at: Mutex<Option<f64>>,
    refresh_failure: Mutex<Option<String>>,
    flow_read_tokens: AtomicBool,
    exchanging_code: AtomicBool,
    observe_tokens: Option<TokenObserver>,
}

impl std::fmt::Debug for McpOAuthProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpOAuthProvider")
            .field("server_id", &self.server_id)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

/// The parts a provider is built from.
pub struct McpOAuthProviderOptions {
    /// The runtime.
    pub runtime: Arc<McpOAuthRuntime>,
    /// The configured server (for the metadata override and step-up scopes).
    pub server: Option<McpServer>,
    /// The server id.
    pub server_id: String,
    /// The session binding.
    pub binding: String,
    /// The generation fence.
    pub operation: Option<McpOAuthOperation>,
    /// The generation snapshot (background).
    pub generation: Option<McpOAuthGeneration>,
    /// The mode.
    pub mode: McpOAuthProviderMode,
    /// The client identity.
    pub identity: McpOAuthClientIdentity,
    /// The private transaction of an attended sign-in.
    pub transaction: Option<Arc<Mutex<McpOAuthSessionTransaction>>>,
    /// The flow of an attended sign-in.
    pub authorization: Option<Arc<Mutex<McpOAuthAuthorizationFlow>>>,
    /// The redirect URI this sign-in listens on.
    pub redirect_uri: Option<String>,
    /// A caller's current check.
    pub is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Every token the provider hands out or receives, before it is used or persisted.
    pub observe_tokens: Option<TokenObserver>,
}

impl McpOAuthProvider {
    /// Build a provider.
    pub fn new(options: McpOAuthProviderOptions) -> Self {
        let runtime = options.runtime;
        let authorization = options.authorization.unwrap_or_else(|| {
            Arc::new(Mutex::new(McpOAuthAuthorizationFlow::new(
                options.server.as_ref().and_then(|server| server.url.as_deref()),
                &*runtime.ids,
            )))
        });
        let guard = match options.operation {
            Some(operation) => ProviderGuard::Operation(operation),
            None => ProviderGuard::Generation(
                options.generation.unwrap_or_else(|| runtime.gate.snapshot(&options.server_id)),
            ),
        };
        let redirect_uri = options.redirect_uri.unwrap_or_else(|| runtime.loopback.redirect_uri.clone());
        Self {
            runtime,
            server: options.server,
            server_id: options.server_id,
            binding: options.binding,
            guard,
            mode: options.mode,
            identity: options.identity,
            transaction: options.transaction,
            authorization,
            redirect_uri,
            is_current: options.is_current.unwrap_or_else(|| Arc::new(|| true)),
            last_tokens: Mutex::new(None),
            refresh_due_at: Mutex::new(None),
            refresh_failure: Mutex::new(None),
            flow_read_tokens: AtomicBool::new(false),
            exchanging_code: AtomicBool::new(false),
            observe_tokens: options.observe_tokens,
        }
    }

    /// The flow this provider signs in with (shared with the loopback listener).
    pub fn flow(&self) -> Arc<Mutex<McpOAuthAuthorizationFlow>> {
        Arc::clone(&self.authorization)
    }

    fn mutation_is_current(&self) -> bool {
        (self.is_current)() && self.sign_in_is_current()
    }

    /// Whether the sign-in is still the one this provider was made for, also when nobody waits for its
    /// connection any more.
    fn sign_in_is_current(&self) -> bool {
        match &self.guard {
            ProviderGuard::Generation(generation) => self.runtime.gate.is_current(generation),
            ProviderGuard::Operation(operation) => self.runtime.gate.is_current_operation(operation),
        }
    }

    fn assert_can_mutate(&self) -> Result<(), String> {
        if !(self.is_current)() {
            return Err("The renderer document is no longer active.".to_owned());
        }
        match &self.guard {
            ProviderGuard::Generation(generation) => {
                self.runtime.gate.assert_mutation_allowed(&self.server_id, generation)
            }
            ProviderGuard::Operation(operation) => {
                self.runtime.gate.assert_mutation_allowed_operation(&self.server_id, operation)
            }
        }
    }

    fn lock_transaction(&self) -> Option<MutexGuard<'_, McpOAuthSessionTransaction>> {
        let transaction = self.transaction.as_ref()?;
        Some(transaction.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn bound_session(&self) -> Result<McpOAuthSession, String> {
        self.assert_can_mutate()?;
        let is_current = || self.mutation_is_current();
        let session = if let Some(transaction) = self.lock_transaction() {
            transaction.read()
        } else {
            self.runtime.store.get(&self.server_id, &is_current).map_err(|error| error.to_string())?
        };
        self.assert_can_mutate()?;
        Ok(if session_matches_mcp_binding(&session, &self.binding) {
            session
        } else {
            McpOAuthSession::bound(self.binding.clone())
        })
    }

    fn save_session(&self, session: &McpOAuthSession) -> Result<(), String> {
        self.assert_can_mutate()?;
        if let Some(mut transaction) = self.lock_transaction() {
            transaction.replace(session.clone());
            drop(transaction);
            self.assert_can_mutate()?;
            return Ok(());
        }
        let is_current = || self.mutation_is_current();
        self.runtime.store.set(&self.server_id, session, &is_current).map_err(|error| error.to_string())
    }

    fn mutate_session(
        &self,
        mutate: &mut dyn FnMut(&McpOAuthSession) -> Option<McpOAuthSession>,
    ) -> Result<Option<McpOAuthSession>, String> {
        if self.transaction.is_some() {
            let next = mutate(&self.bound_session()?);
            if let Some(next) = &next {
                self.save_session(next)?;
            }
            return Ok(next);
        }
        self.assert_can_mutate()?;
        self.update_stored(mutate, &|| self.mutation_is_current())
    }

    /// Saves what the authorization server handed out for a refresh token it takes back. A connection that
    /// was given up meanwhile changes nothing about that: without them the sign-in would be lost. Main
    /// drops them then (`assertCanMutate`, mcp-oauth-provider-core.ts:282).
    fn save_refreshed(
        &self,
        presented: &ObservedTokens,
        tokens: &OAuthTokens,
    ) -> Result<Option<McpOAuthSession>, String> {
        let mut refreshed = |current: &McpOAuthSession| {
            let now = self.runtime.now_ms();
            session_with_refreshed_mcp_tokens(current, &self.binding, Some(presented), tokens, None, now)
        };
        if self.transaction.is_some() {
            return self.mutate_session(&mut refreshed);
        }
        self.update_stored(&mut refreshed, &|| self.sign_in_is_current())
    }

    fn update_stored(
        &self,
        mutate: &mut dyn FnMut(&McpOAuthSession) -> Option<McpOAuthSession>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<Option<McpOAuthSession>, String> {
        let binding = self.binding.clone();
        let mut next: Option<McpOAuthSession> = None;
        self.runtime
            .store
            .update(
                &self.server_id,
                &mut |current| {
                    let base = if session_matches_mcp_binding(current, &binding) {
                        current.clone()
                    } else {
                        McpOAuthSession::bound(binding.clone())
                    };
                    next = mutate(&base);
                    next.clone()
                },
                is_current,
            )
            .map_err(|error| error.to_string())?;
        Ok(next)
    }

    fn sign_in_required(&self, presented: Option<&ObservedTokens>) -> BackgroundAuthError {
        let mut had_stored_sign_in = false;
        let outcome = (|| -> Result<(), String> {
            let session = self.bound_session()?;
            had_stored_sign_in = session.tokens.is_some() || session.grant_id.is_some();
            if let Some(presented) = presented
                && self.mode == McpOAuthProviderMode::Background
            {
                self.mutate_session(&mut |current| {
                    session_after_token_invalidation(current, Some(presented), self.runtime.now_ms())
                })?;
            }
            Ok(())
        })();
        drop(outcome);
        if self.mode == McpOAuthProviderMode::Background && self.mutation_is_current() {
            self.runtime.status.background_sign_in_required(&self.server_id, had_stored_sign_in);
        }
        BackgroundAuthError::SignInRequired(McpOAuthSignInRequiredError)
    }

    fn refused_redirect(&self) -> BackgroundAuthError {
        if let Some(failure) = self.refresh_failure.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            return BackgroundAuthError::RefreshUnavailable(McpOAuthRefreshUnavailableError::new(failure));
        }
        if self.mode == McpOAuthProviderMode::Verify {
            return BackgroundAuthError::Other(McpOAuthVerificationRejectedError.to_string());
        }
        let presented = self
            .flow_read_tokens
            .load(Ordering::SeqCst)
            .then(|| self.last_tokens.lock().unwrap_or_else(PoisonError::into_inner).clone());
        self.sign_in_required(presented.flatten().as_ref())
    }

    /// The redirect URL a sign-in uses.
    pub fn redirect_url(&self) -> &str {
        &self.redirect_uri
    }

    /// `clientMetadata`.
    pub fn client_metadata(&self) -> McpOAuthClientMetadata {
        let name = match &self.identity {
            McpOAuthClientIdentity::Dynamic { client_name } => Some(client_name.as_str()),
            McpOAuthClientIdentity::PreRegistered { .. } => None,
        };
        McpOAuthClientMetadata::new(name, &self.redirect_uri)
    }

    /// `clientMetadataDocument`: identify with Aiden's hosted document instead of registering.
    pub fn client_metadata_document(
        &self,
        metadata: Option<&AuthorizationServerMetadata>,
    ) -> Result<Option<String>, BackgroundAuthError> {
        let Some(url) = &self.runtime.client_metadata_url else { return Ok(None) };
        if matches!(self.identity, McpOAuthClientIdentity::Dynamic { .. })
            && metadata.is_some_and(AuthorizationServerMetadata::supports_client_metadata_document)
        {
            return Ok(Some(url.clone()));
        }
        if self.mode == McpOAuthProviderMode::Background {
            return Err(BackgroundAuthError::SignInRequired(McpOAuthSignInRequiredError));
        }
        Ok(None)
    }

    /// `observeRefreshFailure`: remember why a refresh failed without an OAuth error.
    pub fn observe_refresh_failure(&self, cause: &str) {
        *self.refresh_failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(cause.to_owned());
    }

    /// `state`: the OAuth state of an interactive sign-in.
    pub fn state(&self) -> Result<String, BackgroundAuthError> {
        if self.mode != McpOAuthProviderMode::Interactive {
            return Err(self.refused_redirect());
        }
        self.assert_can_mutate().map_err(BackgroundAuthError::Other)?;
        Ok(self.authorization.lock().unwrap_or_else(PoisonError::into_inner).state.clone())
    }

    /// `saveDiscoveryState`.
    pub fn save_discovery_state(&self, state: &DiscoveryState) -> Result<(), String> {
        self.assert_can_mutate()?;
        self.authorization.lock().unwrap_or_else(PoisonError::into_inner).save_discovery(state)
    }

    /// `discoveryState`: every flow starts here; a background connection without tokens stops
    /// before any discovery request.
    pub fn discovery_state(&self) -> Result<Option<DiscoveryState>, BackgroundAuthError> {
        self.discovery_state_from(None)
    }

    /// [`Self::discovery_state`] after a 401 that named `resource_metadata_url` as the place of the
    /// protected-resource metadata. An earlier discovery that found no such document is made again
    /// there (not in main, which keeps the authorization server it guessed).
    fn discovery_state_from(
        &self,
        resource_metadata_url: Option<&str>,
    ) -> Result<Option<DiscoveryState>, BackgroundAuthError> {
        self.assert_can_mutate().map_err(BackgroundAuthError::Other)?;
        self.flow_read_tokens.store(false, Ordering::SeqCst);
        if self.mode == McpOAuthProviderMode::Background
            && self.bound_session().map_err(BackgroundAuthError::Other)?.tokens.is_none()
        {
            return Err(self.sign_in_required(None));
        }
        let existing = self.authorization.lock().unwrap_or_else(PoisonError::into_inner).discovery_state();
        let Some(server) = &self.server else { return Ok(existing) };
        let Some(url) = &server.url else { return Ok(existing) };
        let metadata_url = mcp_oauth_metadata_url_for_server(server).map_err(BackgroundAuthError::Other)?;
        if let Some(existing) = existing
            && (metadata_url.is_some() || !existing.missed(resource_metadata_url))
        {
            return Ok(Some(existing));
        }
        let is_current = || self.mutation_is_current();
        let options = DiscoveryOptions {
            service_url: url,
            service_headers: server.headers.clone(),
            metadata_url,
            resource_metadata_url: resource_metadata_url.map(str::to_owned),
            timeout: Duration::from_secs(30),
            is_current: Some(&is_current),
        };
        let state = discover_mcp_oauth(&*self.runtime.http, &options)
            .map_err(|failure| BackgroundAuthError::Other(explain_mcp_oauth_failure(&failure).message))?;
        self.assert_can_mutate().map_err(BackgroundAuthError::Other)?;
        self.authorization
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .save_discovery(&state)
            .map_err(BackgroundAuthError::Other)?;
        Ok(Some(state))
    }

    fn configured_client(&self, client_id: &str, client_secret: Option<&str>) -> Result<ClientInformation, String> {
        if let Some(secret) = client_secret
            && aiden_mcp::secrets::is_mcp_field_secret_marker(secret)
        {
            return Err(
                "The saved OAuth client secret for this MCP server is missing on this device. Enter it again in Settings → Skills & Connectors → Connectors."
                    .to_owned(),
            );
        }
        Ok(ClientInformation {
            client_id: client_id.to_owned(),
            client_secret: client_secret.map(str::to_owned),
            ..ClientInformation::default()
        })
    }

    /// `clientInformation`.
    pub fn client_information(&self) -> Result<Option<ClientInformation>, BackgroundAuthError> {
        if let McpOAuthClientIdentity::PreRegistered { client_id, client_secret } = &self.identity {
            return self
                .configured_client(client_id, client_secret.as_deref())
                .map(Some)
                .map_err(BackgroundAuthError::Other);
        }
        let session = self.bound_session().map_err(BackgroundAuthError::Other)?;
        let usable = usable_mcp_client_information(session.client_information.as_ref(), self.runtime.now_ms());
        if usable.is_some() || self.mode != McpOAuthProviderMode::Background {
            return Ok(usable);
        }
        if session.client_information.is_some() {
            let presented = self
                .last_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
                .or_else(|| session.observed_tokens());
            return Err(self.sign_in_required(presented.as_ref()));
        }
        if self.runtime.client_metadata_url.is_none() {
            return Err(self.sign_in_required(None));
        }
        Ok(None)
    }

    /// `saveClientInformation`.
    pub fn save_client_information(&self, information: &ClientInformation) -> Result<(), String> {
        if matches!(self.identity, McpOAuthClientIdentity::PreRegistered { .. }) {
            return Ok(());
        }
        if self.mode == McpOAuthProviderMode::Background {
            return Err(self.refused_redirect().to_string());
        }
        let session = self.bound_session()?;
        self.save_session(&session_with_mcp_client_information(&session, &self.binding, information))
    }

    /// `tokens`: the stored tokens, refreshed first when a background connection's token is due.
    pub fn tokens(&self) -> Result<Option<OAuthTokens>, BackgroundAuthError> {
        self.exchanging_code.store(false, Ordering::SeqCst);
        *self.refresh_failure.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.flow_read_tokens.store(true, Ordering::SeqCst);
        let session = self.bound_session().map_err(BackgroundAuthError::Other)?;
        let mut tokens = session.tokens.clone();
        if let (Some(observe), Some(tokens)) = (&self.observe_tokens, &tokens) {
            observe(tokens);
        }
        *self.last_tokens.lock().unwrap_or_else(PoisonError::into_inner) = session.observed_tokens();
        *self.refresh_due_at.lock().unwrap_or_else(PoisonError::into_inner) = (self.mode
            == McpOAuthProviderMode::Background)
            .then(|| crate::session::mcp_token_refresh_due_at(&session))
            .flatten();
        if self.mode == McpOAuthProviderMode::Background
            && let Some(due) = *self.refresh_due_at.lock().unwrap_or_else(PoisonError::into_inner)
            && self.runtime.now_ms() >= due
            && tokens.is_some()
        {
            tokens = Some(self.refresh()?);
        }
        Ok(tokens)
    }

    /// The stored access token without refreshing (`boundSession().tokens`).
    pub fn stored_access_token(&self) -> Result<Option<String>, BackgroundAuthError> {
        Ok(self.bound_session().map_err(BackgroundAuthError::Other)?.tokens.map(|tokens| tokens.access_token))
    }

    /// The early-refresh moment of the last `tokens` call.
    pub fn token_refresh_due_at(&self) -> Option<f64> {
        *self.refresh_due_at.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Refresh the stored grant now (the transport's 401 recovery or the early refresh).
    pub fn refresh(&self) -> Result<OAuthTokens, BackgroundAuthError> {
        let observed = self.last_tokens.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let refresh = self.runtime.refresh_locks.clone();
        let server_id = self.server_id.clone();
        refresh.with(&server_id, || self.refresh_locked(observed.as_ref(), None, true))
    }

    /// `adaptRemoteOAuthProvider`'s `refresh(staleToken)`: replace `stale`, the access token that
    /// expired or was rejected. Under the grant's refresh lock: when another client already saved
    /// a different token while this one waited, that token is used and nothing is refreshed;
    /// otherwise the refresh runs (`authorizeMcp`). `resource_metadata_url` is the place the server's
    /// refusal named.
    pub fn refresh_stale(
        &self,
        stale: Option<&str>,
        resource_metadata_url: Option<&str>,
    ) -> Result<(), BackgroundAuthError> {
        let refresh = self.runtime.refresh_locks.clone();
        let server_id = self.server_id.clone();
        refresh.with(&server_id, || {
            let current = self.stored_access_token()?;
            if current.is_some() && current.as_deref() != stale {
                return Ok(());
            }
            self.refresh_locked(None, resource_metadata_url, true).map(|_| ())
        })
    }

    /// Pi's `authorizeMcp` for a provider with stored tokens: refresh them, without the refresh
    /// lock. A refresh token the authority calls `invalid_grant` invalidates only the tokens this
    /// provider presented (another client may have rotated them meanwhile), and the flow runs once
    /// more: with the rotated tokens when there are some, otherwise it needs a sign-in.
    pub fn authorize_mcp(&self) -> Result<OAuthTokens, BackgroundAuthError> {
        self.refresh_locked(None, None, true)
    }

    fn refresh_locked(
        &self,
        observed: Option<&ObservedTokens>,
        resource_metadata_url: Option<&str>,
        rerun_on_invalid_grant: bool,
    ) -> Result<OAuthTokens, BackgroundAuthError> {
        let session = self.bound_session().map_err(BackgroundAuthError::Other)?;
        let Some(stored) = session.tokens.clone() else {
            return Err(self.sign_in_required(None));
        };
        if let Some(observed) = observed
            && (stored.access_token != observed.access_token || stored.refresh_token != observed.refresh_token)
        {
            // Another connection (or a process) refreshed the grant while this one waited.
            return Ok(stored);
        }
        let Some(refresh_token) = stored.refresh_token.clone() else {
            return Err(self.sign_in_required(Some(&ObservedTokens::of(&stored, session.grant_id.as_deref()))));
        };
        let discovery = self
            .discovery_state_from(resource_metadata_url)?
            .ok_or_else(|| BackgroundAuthError::Other("OAuth discovery is unavailable.".to_owned()))?;
        let metadata =
            discovery.authorization_server().map_err(|error| BackgroundAuthError::Other(error.message().to_owned()))?;
        // A metadata-document client stores no registration: the document URL is the client id.
        let client = match self.client_information()? {
            Some(client) => client,
            None => match &self.runtime.client_metadata_url {
                Some(url) => ClientInformation::new(url.clone()),
                None => {
                    return Err(BackgroundAuthError::Other("The OAuth client registration is unavailable.".to_owned()));
                }
            },
        };
        let service_url = self.server.as_ref().and_then(|server| server.url.as_deref()).unwrap_or_default();
        let resource = select_resource(service_url, discovery.resource_metadata.as_ref())
            .map_err(|error| BackgroundAuthError::Other(error.message().to_owned()))?;
        // Held until the tokens are saved.
        let Some(_on_its_way) = self.runtime.refresh_locks.renewals.begin() else {
            return Err(BackgroundAuthError::Other("Aiden is quitting.".to_owned()));
        };
        let result = refresh_tokens(
            &*self.runtime.http,
            &metadata.token_endpoint,
            &client,
            &metadata.token_endpoint_auth_methods(),
            &refresh_token,
            resource.as_deref(),
            Duration::from_secs(30),
        )
        .map_err(|failure| failure.from_guessed_address(discovery.is_guessed()));
        let tokens = match result {
            Ok(tokens) => tokens,
            Err(failure) => {
                // `transientStatus` + `mapAuthorizationError`: a network failure, 408, 429 or a 5xx
                // keeps the sign-in, unless the server named the grant or client dead. So does any
                // other answer of an address that was only guessed (not in main).
                let status = failure.status().unwrap_or(0);
                let transient = !failure.names_dead_grant()
                    && (failure.is_from_guessed_address()
                        || failure.kind() == &FailureKind::Network
                        || matches!(status, 408 | 429)
                        || status >= 500);
                if transient {
                    let cause = McpOAuthRefreshUnavailableError::new(explain_mcp_oauth_failure(&failure).message);
                    return Err(BackgroundAuthError::RefreshUnavailable(cause));
                }
                let invalid_client = failure.code() == Some("invalid_client");
                let presented = ObservedTokens::of(&stored, session.grant_id.as_deref());
                let outcome = self
                    .mutate_session(&mut |current| {
                        if invalid_client {
                            let mut next =
                                session_after_token_invalidation(current, Some(&presented), self.runtime.now_ms())
                                    .unwrap_or_else(|| current.clone());
                            next.client_information = None;
                            next.code_verifier = None;
                            next.rejected_refresh = None;
                            Some(next)
                        } else {
                            // `invalid_grant`, `unauthorized_client`, or a refusal without an OAuth
                            // error document: the stored grant is dead.
                            session_after_token_invalidation(current, Some(&presented), self.runtime.now_ms())
                        }
                    })
                    .map_err(BackgroundAuthError::Other)?;
                if outcome.is_some() {
                    self.runtime.status.auth_failure(&self.server_id, AuthFailureReason::InvalidGrant);
                }
                // Pi's `authorizeMcp`: after `invalid_grant` the flow runs once more (`runFlow`).
                if rerun_on_invalid_grant && failure.code() == Some("invalid_grant") {
                    return self.refresh_locked(None, resource_metadata_url, false);
                }
                return Err(self.sign_in_required(None));
            }
        };
        if let Some(observe) = &self.observe_tokens {
            // A refresh that rotates only the access token leaves the refresh token in use.
            let refresh_token = tokens.refresh_token.clone().or_else(|| Some(refresh_token.clone()));
            observe(&OAuthTokens { refresh_token, ..tokens.clone() });
        }
        let presented = ObservedTokens::of(&stored, session.grant_id.as_deref());
        let saved = self.save_refreshed(&presented, &tokens).map_err(BackgroundAuthError::Other)?;
        if let Some(saved) = saved {
            *self.last_tokens.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(ObservedTokens::of(&tokens, saved.grant_id.as_deref()));
        }
        self.runtime.status.clear_auth_failure(&self.server_id);
        Ok(tokens)
    }

    /// `saveTokens`: merge tokens the flow hands back (a code exchange always wins).
    pub fn save_tokens(&self, received: &OAuthTokens) -> Result<(), String> {
        self.assert_can_mutate()?;
        let mut tokens = received.clone();
        if tokens.expires_in.is_some_and(|expires| !expires.is_finite() || expires < 0.0) {
            tokens.expires_in = None;
        }
        if self.mode == McpOAuthProviderMode::Background {
            self.runtime.status.clear_auth_failure(&self.server_id);
        }
        // Register the exact material before either persistence or transport reuse (a child
        // agent's redactor must know a token before it reaches disk).
        if let Some(observe) = &self.observe_tokens {
            observe(&tokens);
        }
        let exchanged = self.exchanging_code.swap(false, Ordering::SeqCst);
        let requested_scope = self.authorization.lock().unwrap_or_else(PoisonError::into_inner).requested_scope.clone();
        let observed = self.last_tokens.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let next = self.mutate_session(&mut |current| {
            if exchanged {
                Some(session_with_saved_mcp_tokens(
                    current,
                    &self.binding,
                    &tokens,
                    requested_scope.as_deref(),
                    self.runtime.now_ms(),
                ))
            } else {
                session_with_refreshed_mcp_tokens(
                    current,
                    &self.binding,
                    observed.as_ref(),
                    &tokens,
                    requested_scope.as_deref(),
                    self.runtime.now_ms(),
                )
            }
        })?;
        if let Some(next) = next {
            *self.last_tokens.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(ObservedTokens::of(&tokens, next.grant_id.as_deref()));
        }
        Ok(())
    }

    /// `saveCodeVerifier`.
    pub fn save_code_verifier(&self, verifier: &str) -> Result<(), String> {
        if self.mode != McpOAuthProviderMode::Interactive {
            return Err(self.refused_redirect().to_string());
        }
        let session = self.bound_session()?;
        self.save_session(&McpOAuthSession { code_verifier: Some(verifier.to_owned()), ..session })
    }

    /// `codeVerifier`.
    pub fn code_verifier(&self) -> Result<String, String> {
        self.exchanging_code.store(true, Ordering::SeqCst);
        let verifier = self.bound_session()?.code_verifier;
        verifier.ok_or_else(|| "Missing PKCE code verifier — restart the sign-in.".to_owned())
    }

    /// `redirectToAuthorization`: bind the browser URL to this sign-in and open it.
    pub fn redirect_to_authorization(&self, url: &Url) -> Result<Url, BackgroundAuthError> {
        if self.mode != McpOAuthProviderMode::Interactive {
            return Err(self.refused_redirect());
        }
        let session = self.bound_session().map_err(BackgroundAuthError::Other)?;
        let scope = mcp_interactive_authorization_scope(
            self.server.as_ref().and_then(|server| server.url.as_deref()),
            session.tokens.as_ref().and_then(|tokens| tokens.scope.as_deref()).or(session.granted_scope.as_deref()),
        );
        let bound = self
            .authorization
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .authorization_url(url, scope.as_deref())
            .map_err(BackgroundAuthError::Other)?;
        self.assert_can_mutate().map_err(BackgroundAuthError::Other)?;
        (self.runtime.open_browser)(bound.as_str()).map_err(BackgroundAuthError::Other)?;
        Ok(bound)
    }

    /// `invalidateCredentials`.
    pub fn invalidate_credentials(&self, scope: CredentialScope) -> Result<(), String> {
        self.assert_can_mutate()?;
        if matches!(scope, CredentialScope::All | CredentialScope::Discovery) {
            self.authorization.lock().unwrap_or_else(PoisonError::into_inner).clear_discovery();
        }
        if scope == CredentialScope::Discovery {
            return Ok(());
        }
        if self.mode != McpOAuthProviderMode::Background {
            let session = self.bound_session()?;
            let mut next = session.clone();
            if matches!(scope, CredentialScope::All | CredentialScope::Tokens) {
                let granted = next
                    .tokens
                    .as_ref()
                    .and_then(|tokens| tokens.scope.clone())
                    .filter(|scope| !scope.is_empty())
                    .or_else(|| next.granted_scope.clone());
                next.tokens = None;
                next.expires_at = None;
                if granted.is_some() {
                    next.granted_scope = granted;
                }
            }
            if matches!(scope, CredentialScope::All | CredentialScope::Client) {
                next.client_information = None;
            }
            if matches!(scope, CredentialScope::All | CredentialScope::Verifier) {
                next.code_verifier = None;
            }
            return self.save_session(&next);
        }
        if matches!(scope, CredentialScope::All | CredentialScope::Tokens) {
            let observed = self.last_tokens.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let next = self.mutate_session(&mut |current| {
                let invalidated = session_after_token_invalidation(current, observed.as_ref(), self.runtime.now_ms())
                    .or_else(|| {
                        (scope == CredentialScope::All
                            && current.tokens.is_none()
                            && (current.client_information.is_some()
                                || current.code_verifier.is_some()
                                || current.rejected_refresh.is_some()))
                        .then(|| current.clone())
                    });
                invalidated.map(|mut next| {
                    if scope == CredentialScope::All {
                        next.client_information = None;
                        next.code_verifier = None;
                        next.rejected_refresh = None;
                    }
                    next
                })
            })?;
            if next.is_some() && self.mutation_is_current() {
                self.runtime.status.auth_failure(&self.server_id, AuthFailureReason::InvalidGrant);
            }
            return Ok(());
        }
        let mut next = self.bound_session()?;
        if scope == CredentialScope::Verifier {
            next.code_verifier = None;
        }
        if scope == CredentialScope::Client {
            next.client_information = None;
        }
        self.save_session(&next)
    }
}

/// `invalidateCredentials`' scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialScope {
    /// Everything.
    All,
    /// The client registration.
    Client,
    /// The tokens.
    Tokens,
    /// The PKCE verifier.
    Verifier,
    /// The discovery state.
    Discovery,
}

/// Provider for a background connection (stored tokens only).
pub fn background_provider(
    runtime: Arc<McpOAuthRuntime>,
    server: &McpServer,
    is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
) -> Result<McpOAuthProvider, String> {
    background_provider_with_observer(runtime, server, is_current, None)
}

/// A background provider. Every token it reads or refreshes replaces the server's registered sign-in
/// secrets before it is used or persisted, and reaches `observe_tokens` (a child agent's redactor).
pub fn background_provider_with_observer(
    runtime: Arc<McpOAuthRuntime>,
    server: &McpServer,
    is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    observe_tokens: Option<TokenObserver>,
) -> Result<McpOAuthProvider, String> {
    let server_id = server.id.clone();
    let register: TokenObserver = Arc::new(move |tokens| {
        if let Some(observe) = &observe_tokens {
            observe(tokens);
        }
        replace_mcp_server_oauth_secrets(&server_id, &tokens.to_value());
    });
    Ok(McpOAuthProvider::new(McpOAuthProviderOptions {
        runtime: Arc::clone(&runtime),
        server: Some(server.clone()),
        server_id: server.id.clone(),
        binding: mcp_oauth_binding_for_server(server)?,
        operation: None,
        generation: Some(runtime.gate.snapshot(&server.id)),
        mode: McpOAuthProviderMode::Background,
        identity: mcp_oauth_client_identity(server),
        transaction: None,
        authorization: None,
        redirect_uri: None,
        is_current,
        observe_tokens: Some(register),
    }))
}

/// `readMcpOAuthSignInState`: Settings' view; an unreadable session needs a new sign-in.
pub fn read_mcp_oauth_sign_in_state(
    store: &dyn McpOAuthSessionStore,
    server_id: &str,
    server: Option<&McpServer>,
) -> Result<McpOAuthSignInState, McpOAuthStoreError> {
    let session = match store.get(server_id, &|| true) {
        Ok(session) => session,
        Err(error) if error.is_storage_unavailable() => {
            return Ok(McpOAuthSignInState { authorized: false, needs_sign_in: true, has_session: true });
        }
        Err(error) => return Err(error),
    };
    let binding = server.and_then(|server| mcp_oauth_binding_for_server(server).ok());
    Ok(mcp_oauth_sign_in_state(&session, binding.as_deref()))
}

/// The result of an attended sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthAuthorizationResult {
    /// The sign-in was stored.
    pub authorized: bool,
    /// The sign-in was stored but the follow-up connection failed for a non-auth reason.
    pub connection_error: Option<String>,
}

/// What `authorize_mcp_server` may be given by its caller.
#[derive(Default)]
pub struct AuthorizeOptions {
    /// A trusted renderer's current check.
    pub is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// The owner's cancellation.
    pub owner_signal: Option<AbortSignal>,
    /// An operation the caller already reserved.
    pub reserved_operation: Option<McpOAuthOperation>,
}

fn cancellation(reason: Option<AbortReason>) -> McpOAuthFailure {
    match reason {
        Some(reason) => McpOAuthFailure::plain(reason.message()),
        None => McpOAuthFailure::plain("MCP authorization was superseded by a config change."),
    }
}

/// `isRedirectUriRegistrationRejection`: the authorization server refused to register this redirect
/// URI. A 403 refuses the app itself, whatever its redirect.
fn is_redirect_uri_rejection(error: &McpOAuthFailure) -> bool {
    match error.kind() {
        FailureKind::Registration { status: 403, .. } => false,
        FailureKind::Registration { status: 400, .. } => true,
        FailureKind::Registration { body, .. } => body.contains("invalid_redirect_uri"),
        _ => false,
    }
}

struct FlowCallback {
    flow: Arc<Mutex<McpOAuthAuthorizationFlow>>,
}

impl LoopbackCallback for FlowCallback {
    fn callback(&self, url: &Url) -> Result<CallbackResult, String> {
        self.flow.lock().unwrap_or_else(PoisonError::into_inner).callback(url)
    }
}

/// `authorizeMcpServerWithRuntime`: open the browser, capture the code on the loopback, exchange
/// it, verify the connection and store the tokens.
pub fn authorize_mcp_server(
    runtime: &Arc<McpOAuthRuntime>,
    server: &McpServer,
    options: AuthorizeOptions,
) -> Result<McpOAuthAuthorizationResult, ExplainedMcpOAuthFailure> {
    let is_current = options.is_current.clone().unwrap_or_else(|| Arc::new(|| true));
    let current = || is_current();
    let preset_host = McpPresetHost { platform: "darwin".to_owned(), homedir: String::new() };
    if let Err(error) = assert_mcp_preset_server(server, &preset_host) {
        return Err(explain_mcp_oauth_failure(&McpOAuthFailure::plain(error)));
    }
    if server.transport == McpTransport::Stdio {
        return Err(explain_mcp_oauth_failure(&McpOAuthFailure::plain(
            "OAuth applies only to remote (HTTP) MCP servers.",
        )));
    }
    let Some(service_url) = server.url.clone() else {
        return Err(explain_mcp_oauth_failure(&McpOAuthFailure::plain("Add the server URL before authorizing.")));
    };
    let binding = mcp_oauth_binding_for_server(server)
        .map_err(|error| explain_mcp_oauth_failure(&McpOAuthFailure::plain(error)))?;
    let identity = mcp_oauth_client_identity(server);
    if !current() {
        return Err(explain_mcp_oauth_failure(&McpOAuthFailure::plain("The renderer document is no longer active.")));
    }
    let operation = match options.reserved_operation {
        Some(operation) => operation,
        None => {
            runtime.gate.begin(&server.id).map_err(|error| explain_mcp_oauth_failure(&McpOAuthFailure::plain(error)))?
        }
    };
    if !runtime.gate.is_current_operation(&operation) {
        let aborted = operation.signal.reason();
        runtime.gate.end(&operation);
        return Err(explain_mcp_oauth_failure(&cancellation(aborted)));
    }
    let operation_is_current = || current() && runtime.gate.is_current_operation(&operation);
    let mut previous_session = McpOAuthSession::default();
    let mut loopback: Option<McpOAuthLoopback> = None;
    let mut commit_attempted = false;
    let result = (|| -> Result<McpOAuthAuthorizationResult, McpOAuthFailure> {
        previous_session = match runtime.store.get(&server.id, &operation_is_current) {
            Ok(session) => session,
            Err(error) if error.is_storage_unavailable() => McpOAuthSession::default(),
            Err(error) => return Err(McpOAuthFailure::plain(error.to_string())),
        };
        let transaction = Arc::new(Mutex::new(McpOAuthSessionTransaction::new(session_for_mcp_authorization_attempt(
            &previous_session,
            &binding,
            runtime.ids.uuid(),
        ))));
        let flow = Arc::new(Mutex::new(McpOAuthAuthorizationFlow::new(Some(&service_url), &*runtime.ids)));
        // The owner's cancellation, a cancelled or superseded sign-in and a sibling that committed
        // first all release the listener.
        let signal = AbortSignal::new();
        for source in std::iter::once(&operation.signal).chain(&options.owner_signal) {
            let signal = signal.clone();
            source.on_abort(move |reason| signal.abort(reason));
        }
        let listener = start_mcp_oauth_loopback(McpOAuthLoopbackOptions {
            port: runtime.loopback.port,
            redirect_uri: runtime.loopback.redirect_uri.clone(),
            label: if server.name.is_empty() { "MCP server".to_owned() } else { server.name.clone() },
            timeout: runtime.loopback.timeout,
            state: flow.lock().unwrap_or_else(PoisonError::into_inner).state.clone(),
            authorization: Arc::new(FlowCallback { flow: Arc::clone(&flow) }),
            signal: Some(signal.clone()),
            host: runtime.loopback.host.clone(),
            render_page: None,
        })
        .map_err(McpOAuthFailure::plain)?;
        let mut redirect_uri = listener.redirect_uri().to_owned();
        // A dynamic client may redirect to either loopback name; a pre-registered one keeps the
        // URI its owner registered.
        let mut loopback_host = match identity {
            McpOAuthClientIdentity::Dynamic { .. } => McpOAuthLoopbackHost::of(&redirect_uri),
            McpOAuthClientIdentity::PreRegistered { .. } => None,
        };
        if loopback_host.is_some()
            && let Some(preferred) = runtime.gate.loopback_host(&server.id)
        {
            redirect_uri = preferred.apply(&redirect_uri).map_err(McpOAuthFailure::plain)?;
            loopback_host = Some(preferred);
        }
        loopback = Some(listener);
        // Tokens of this attempt are known to the redactor before they are used. A failed attempt
        // drops them again and leaves the live connection's registered tokens alone.
        let attempt = Arc::new(McpServerSecretScope::open(&server.id));
        let observe: TokenObserver = {
            let attempt = Arc::clone(&attempt);
            Arc::new(move |tokens| attempt.replace_tokens(&tokens.to_value()))
        };
        let sign_in = |mode: McpOAuthProviderMode, redirect_uri: &str| {
            McpOAuthProvider::new(McpOAuthProviderOptions {
                runtime: Arc::clone(runtime),
                server: Some(server.clone()),
                server_id: server.id.clone(),
                binding: binding.clone(),
                operation: Some(operation.clone()),
                generation: None,
                mode,
                identity: identity.clone(),
                transaction: Some(Arc::clone(&transaction)),
                authorization: Some(Arc::clone(&flow)),
                redirect_uri: Some(redirect_uri.to_owned()),
                is_current: Some(Arc::clone(&is_current)),
                observe_tokens: Some(Arc::clone(&observe)),
            })
        };
        let mut provider = sign_in(McpOAuthProviderMode::Interactive, &redirect_uri);
        // 1. Probe without tokens: a 401 starts discovery, registration and the browser.
        let challenge = match runtime.connection.probe(server) {
            ProbeOutcome::SignInRequired(challenge) => challenge,
            ProbeOutcome::Authorized => SignInChallenge::default(),
            ProbeOutcome::Rejected(message) | ProbeOutcome::Unavailable(message) => {
                return Err(McpOAuthFailure::plain(message));
            }
        };
        if let Some(reason) = operation.signal.reason() {
            return Err(cancellation(Some(reason)));
        }
        // 2. Discovery, client identity, PKCE and the browser.
        let discovery = provider
            .discovery_state_from(challenge.resource_metadata_url.as_deref())
            .map_err(|error| McpOAuthFailure::plain(error.to_string()))?
            .ok_or_else(|| McpOAuthFailure::plain("OAuth discovery is unavailable."))?;
        let metadata = discovery.authorization_server()?;
        let resource = select_resource(&service_url, discovery.resource_metadata.as_ref())?;
        let wanted = challenge.wanted_scope(discovery.resource_metadata.as_ref());
        let client = match identity.clone() {
            McpOAuthClientIdentity::PreRegistered { client_id, client_secret } => {
                provider.configured_client(&client_id, client_secret.as_deref()).map_err(McpOAuthFailure::plain)?
            }
            McpOAuthClientIdentity::Dynamic { .. } => {
                let document = provider
                    .client_metadata_document(Some(&metadata))
                    .map_err(|error| McpOAuthFailure::plain(error.to_string()))?;
                match document {
                    Some(url) => ClientInformation::new(url),
                    None => {
                        let Some(endpoint) = metadata.registration_endpoint.clone() else {
                            return Err(McpOAuthFailure::plain(
                                "This authorization server does not support dynamic client registration.",
                            ));
                        };
                        let register = |provider: &McpOAuthProvider| {
                            register_client(
                                &*runtime.http,
                                &endpoint,
                                &provider.client_metadata(),
                                wanted.as_deref(),
                                Duration::from_secs(30),
                            )
                        };
                        let registered = match (register(&provider), loopback_host) {
                            (Err(error), Some(host)) if is_redirect_uri_rejection(&error) && !signal.is_aborted() => {
                                redirect_uri = host.alternate().apply(&redirect_uri).map_err(McpOAuthFailure::plain)?;
                                loopback_host = Some(host.alternate());
                                provider = sign_in(McpOAuthProviderMode::Interactive, &redirect_uri);
                                register(&provider)?
                            }
                            (registered, _) => registered?,
                        };
                        provider.save_client_information(&registered).map_err(McpOAuthFailure::plain)?;
                        registered
                    }
                }
            }
        };
        let pkce = Pkce::for_verifier(format!(
            "{}{}",
            runtime.ids.uuid().replace('-', ""),
            runtime.ids.uuid().replace('-', "")
        ));
        provider.save_code_verifier(&pkce.verifier).map_err(McpOAuthFailure::plain)?;
        provider.state().map_err(|error| McpOAuthFailure::plain(error.to_string()))?;
        let granted = mcp_interactive_authorization_scope(
            Some(&service_url),
            transaction.lock().unwrap_or_else(PoisonError::into_inner).read().granted_scope.as_deref(),
        );
        // Granted scopes are asked for again, so a re-authorization never narrows the grant.
        let merged = crate::session::mcp_scope_tokens(&[granted.as_deref(), wanted.as_deref()]);
        let scope = (!merged.is_empty()).then(|| merged.join(" "));
        let state = flow.lock().unwrap_or_else(PoisonError::into_inner).state.clone();
        let authorization_url = crate::client::authorization_request_url(
            &metadata.authorization_endpoint,
            &client.client_id,
            &redirect_uri,
            &state,
            &pkce.challenge,
            scope.as_deref(),
            resource.as_deref(),
        )?;
        provider
            .redirect_to_authorization(&authorization_url)
            .map_err(|error| McpOAuthFailure::plain(error.to_string()))?;
        // Until a callback arrives, a concurrent sign-in (or the next one after an unanswered
        // redirect) tries the other loopback name; the name that reached Aiden is kept.
        if let Some(host) = loopback_host {
            runtime.gate.set_loopback_host(&server.id, host.alternate());
        }
        // 3. The browser consent, then the code exchange.
        let listener =
            loopback.as_ref().ok_or_else(|| McpOAuthFailure::plain("The sign-in listener is unavailable."))?;
        let code = listener.wait_for_code();
        if let Some(host) = loopback_host
            && listener.callback_received()
        {
            runtime.gate.set_loopback_host(&server.id, host);
        }
        let code = code.map_err(McpOAuthFailure::plain)?;
        let exchange = flow.lock().unwrap_or_else(PoisonError::into_inner).code_exchange(&code);
        let verifier = provider.code_verifier().map_err(McpOAuthFailure::plain)?;
        let mut tokens = exchange_code(
            &*runtime.http,
            &metadata.token_endpoint,
            &client,
            &metadata.token_endpoint_auth_methods(),
            &CodeExchangeRequest {
                code: &exchange.authorization_code,
                redirect_uri: &redirect_uri,
                verifier: &verifier,
                resource: resource.as_deref(),
            },
            Duration::from_secs(30),
        )?;
        // A token response without `scope` grants what was requested (RFC 6749 §5.1).
        if tokens.scope.as_deref().is_none_or(str::is_empty)
            && let Some(scope) = &scope
        {
            tokens.scope = Some(scope.clone());
        }
        provider.save_tokens(&tokens).map_err(McpOAuthFailure::plain)?;
        if transaction.lock().unwrap_or_else(PoisonError::into_inner).read().tokens.is_none() {
            return Err(McpOAuthFailure::plain("The authorization server did not issue tokens. Try Authorize again."));
        }
        // 4. Verify the new tokens without opening another browser tab.
        let stored =
            transaction.lock().unwrap_or_else(PoisonError::into_inner).read().tokens.clone().ok_or_else(|| {
                McpOAuthFailure::plain("The authorization server did not issue tokens. Try Authorize again.")
            })?;
        let mut connection_error = None;
        match runtime.connection.verify_with(
            server,
            &stored,
            Arc::new(sign_in(McpOAuthProviderMode::Verify, &redirect_uri)),
        ) {
            ProbeOutcome::Authorized => {}
            ProbeOutcome::SignInRequired(_) | ProbeOutcome::Rejected(_) => {
                return Err(McpOAuthFailure::plain(McpOAuthVerificationRejectedError.to_string()));
            }
            ProbeOutcome::Unavailable(message) => {
                let message = redact_diagnostic_text(&message);
                connection_error = Some(
                    mcp_oauth_display_text(Some(&message), 300).unwrap_or_else(|| "Connection failed.".to_owned()),
                );
            }
        }
        // 5. Commit. Claiming it ends this server's other running sign-ins, so none of them can
        // overwrite this session.
        if !current() || !runtime.gate.claim_commit(&operation) {
            return Err(cancellation(operation.signal.reason()));
        }
        commit_attempted = true;
        let committed = transaction.lock().unwrap_or_else(PoisonError::into_inner).read();
        (runtime.publish)(&server.id, &mut || runtime.store.set(&server.id, &committed, &operation_is_current))
            .map_err(|error| McpOAuthFailure::plain(error.to_string()))?;
        if let Some(tokens) = &committed.tokens {
            replace_mcp_server_oauth_secrets(&server.id, &tokens.to_value());
        }
        crate::session::clear_mcp_step_up_scope(Some(&service_url));
        runtime.status.clear_auth_failure(&server.id);
        if let Some(listener) = &loopback {
            listener.finish(McpOAuthCallbackPage::Connected);
        }
        Ok(McpOAuthAuthorizationResult { authorized: true, connection_error })
    })();
    match result {
        Ok(value) => {
            runtime.gate.end(&operation);
            if let Some(listener) = loopback {
                listener.close();
            }
            Ok(value)
        }
        Err(error) => {
            // Whatever step an aborted sign-in stopped in, it reports why it was aborted.
            let aborted = operation.signal.reason();
            let error = aborted.clone().map_or(error, |reason| cancellation(Some(reason)));
            if commit_attempted && runtime.gate.is_current_operation(&operation) {
                let rollback = if has_mcp_oauth_session_data(&previous_session) {
                    (runtime.publish)(&server.id, &mut || {
                        runtime
                            .store
                            .set(&server.id, &previous_session, &|| runtime.gate.is_current_operation(&operation))
                    })
                } else {
                    (runtime.publish)(&server.id, &mut || {
                        runtime.store.clear(&server.id, &|| runtime.gate.is_current_operation(&operation))
                    })
                };
                drop(rollback);
            }
            let explained = explain_mcp_oauth_failure(&error);
            if let Some(listener) = &loopback {
                listener.finish(match aborted {
                    Some(AbortReason::CompletedElsewhere) => McpOAuthCallbackPage::CompletedElsewhere,
                    _ => McpOAuthCallbackPage::Failed(explained.message.clone()),
                });
            }
            runtime.gate.end(&operation);
            if let Some(listener) = loopback {
                listener.close();
            }
            Err(explained)
        }
    }
}

/// The authorization server URL one server would use, for Settings' diagnostics.
pub fn authorization_server_url_for(server: &McpServer) -> Option<String> {
    let value: Value = server.to_value();
    value
        .get("url")
        .and_then(Value::as_str)
        .and_then(|url| Url::parse(url).ok())
        .map(|url| format!("{}//{}/", url.scheme(), url.host_str().unwrap_or_default()))
}

/// `parseMcpOAuthEndpointUrl` re-exported for the app's browser open.
pub fn checked_browser_url(url: &str, service_url: Option<&str>) -> Result<String, String> {
    let parsed = parse_mcp_oauth_endpoint_url(url, service_url)?;
    let host = Url::parse(&parsed).ok().and_then(|url| url.host_str().map(str::to_owned));
    if let Some(host) = host
        && is_loopback_oauth_host(&host)
        && service_url.is_none()
    {
        return Err(
            "OAuth endpoint URL requires HTTPS (or HTTP on loopback), without credentials or a fragment.".to_owned()
        );
    }
    Ok(parsed)
}
