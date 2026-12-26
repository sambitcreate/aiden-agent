//! `main/services/mcp-oauth.ts`: the app's MCP OAuth wiring. One [`McpOAuthServices`] per process
//! owns the encrypted session store, the operation gate, the refresh locks and the live status;
//! each server gets its own [`McpOAuthRuntime`] whose OAuth HTTP client is that server's fetch
//! policy (its headers stay on its origin) and whose browser open is checked against its URL.
//!
//! The desktop and `aiden serve` build one through their `McpManager`; Settings → Connectors'
//! Authorize / Sign out and every background connection of an OAuth server go through it.

use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds};
use aiden_mcp::fetch_policy::{McpFetch, McpFetchPolicy, SystemFetch};
use aiden_mcp::http_transport::{HttpAuthProvider, McpHttpTransport};
use aiden_mcp::rpc::McpError;
use aiden_mcp::server::McpServer;
use aiden_mcp::status_events::{McpAuthFailure, McpLiveStatusRegistry};

use crate::client::{AIDEN_MCP_CLIENT_METADATA_URL, ExplainedMcpOAuthFailure};
use crate::hook::{McpHttpConnectionPorts, McpOAuthAuthProvider, mcp_oauth_fetch_policy_options};
use crate::http::{HttpClient, UreqHttp};
use crate::operation::McpOAuthOperationGate;
use crate::provider::{
    AuthFailureReason, AuthorizeOptions, McpOAuthAuthorizationResult, McpOAuthConnectionPorts, McpOAuthLoopbackConfig,
    McpOAuthRuntime, McpOAuthStatusSink, OpenBrowser, Publish, RefreshLocks, authorize_mcp_server, background_provider,
    checked_browser_url, read_mcp_oauth_sign_in_state,
};
use crate::session::McpOAuthSignInState;
use crate::signal::AbortSignal;
use crate::store::McpOAuthSessionStore;

/// `AUTH_TIMEOUT_MS`: how long a sign-in may wait in the browser.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// `mcpLiveStatus` as the provider's status sink.
impl McpOAuthStatusSink for McpLiveStatusRegistry {
    fn clear_auth_failure(&self, server_id: &str) {
        McpLiveStatusRegistry::clear_auth_failure(self, server_id);
    }

    fn auth_failure(&self, server_id: &str, reason: AuthFailureReason) {
        let reason = match reason {
            AuthFailureReason::InvalidGrant => McpAuthFailure::InvalidGrant,
            AuthFailureReason::NeedsSignIn => McpAuthFailure::NeedsSignIn,
        };
        McpLiveStatusRegistry::auth_failure(self, server_id, reason);
    }

    fn background_sign_in_required(&self, server_id: &str, had_stored_sign_in: bool) {
        McpLiveStatusRegistry::background_sign_in_required(self, server_id, had_stored_sign_in);
    }
}

/// The OAuth HTTP client a server's runtime uses: production builds the server's own fetch policy
/// (`UreqHttp`), tests may hand a loopback client.
pub type HttpFor = Arc<dyn Fn(&McpServer) -> Result<Arc<dyn HttpClient>, String> + Send + Sync>;

/// The remote transport's fetch (`SystemFetch` in production).
pub type FetchFor = Arc<dyn Fn() -> Arc<dyn McpFetch> + Send + Sync>;

/// What the app hands [`McpOAuthServices::new`].
pub struct McpOAuthServicesOptions {
    /// The encrypted session store (`mcp-oauth.json` under the user data directory).
    pub store: Arc<dyn McpOAuthSessionStore>,
    /// Live sign-in health (`mcpLiveStatus`).
    pub status: Arc<dyn McpOAuthStatusSink>,
    /// Opens a checked URL in the system browser: only ever called by an explicit Authorize.
    pub open_browser: OpenBrowser,
    /// Fence configuration leases around a credential publication.
    pub publish: Publish,
    /// The running Aiden release.
    pub client_version: String,
}

/// The process's MCP OAuth wiring (`mcp-oauth.ts`' module state). A clone shares the store, the
/// gate, the locks and the status.
#[derive(Clone)]
pub struct McpOAuthServices {
    store: Arc<dyn McpOAuthSessionStore>,
    gate: Arc<McpOAuthOperationGate>,
    status: Arc<dyn McpOAuthStatusSink>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    open_browser: OpenBrowser,
    connection: Arc<dyn McpOAuthConnectionPorts>,
    client_version: String,
    loopback: McpOAuthLoopbackConfig,
    client_metadata_url: Option<String>,
    refresh_locks: Arc<RefreshLocks>,
    publish: Publish,
    http_for: HttpFor,
    fetch_for: FetchFor,
}

impl std::fmt::Debug for McpOAuthServices {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpOAuthServices").field("client_version", &self.client_version).finish_non_exhaustive()
    }
}

fn production_http(server: &McpServer) -> Result<Arc<dyn HttpClient>, String> {
    let Some(url) = server.url.clone() else { return Err("This MCP server needs a URL.".to_owned()) };
    UreqHttp::with_service_headers(url, server.headers.clone())
        .map(|http| Arc::new(http) as Arc<dyn HttpClient>)
        .map_err(|error| error.to_string())
}

impl McpOAuthServices {
    /// The production wiring: the fixed loopback redirect (`127.0.0.1:41390`), the five-minute
    /// browser wait, the system clock and ids, and each server's own fetch policy.
    pub fn new(options: McpOAuthServicesOptions) -> Self {
        Self {
            store: options.store,
            gate: Arc::new(McpOAuthOperationGate::new()),
            status: options.status,
            ids: Arc::new(RandomIds),
            clock: Arc::new(aiden_core::SystemClock::new()),
            open_browser: options.open_browser,
            connection: Arc::new(McpHttpConnectionPorts::new()),
            client_version: options.client_version,
            loopback: McpOAuthLoopbackConfig { timeout: AUTH_TIMEOUT, ..McpOAuthLoopbackConfig::default() },
            client_metadata_url: AIDEN_MCP_CLIENT_METADATA_URL.map(str::to_owned),
            refresh_locks: Arc::new(RefreshLocks::default()),
            publish: options.publish,
            http_for: Arc::new(production_http),
            fetch_for: Arc::new(|| SystemFetch::new() as Arc<dyn McpFetch>),
        }
    }

    /// Replace the loopback settings (tests bind port `0`).
    #[must_use]
    pub fn with_loopback(mut self, loopback: McpOAuthLoopbackConfig) -> Self {
        self.loopback = loopback;
        self
    }

    /// Replace the remote transport's fetch (tests).
    #[must_use]
    pub fn with_fetch(mut self, fetch_for: FetchFor) -> Self {
        self.fetch_for = fetch_for;
        self
    }

    /// The encrypted session store.
    pub fn store(&self) -> &Arc<dyn McpOAuthSessionStore> {
        &self.store
    }

    /// `server`'s runtime: the shared store, gate and locks, with an OAuth HTTP client over the
    /// server's own policy and a browser open checked against its URL.
    pub fn runtime_for(&self, server: &McpServer) -> Result<Arc<McpOAuthRuntime>, String> {
        let http = (self.http_for)(server)?;
        let open = Arc::clone(&self.open_browser);
        let service_url = server.url.clone();
        let open_browser: OpenBrowser = Arc::new(move |url: &str| {
            // `shell.openExternal(parseMcpOAuthEndpointUrl(url, server.url))`.
            let checked = checked_browser_url(url, service_url.as_deref())?;
            open(&checked)
        });
        Ok(Arc::new(McpOAuthRuntime {
            store: Arc::clone(&self.store),
            gate: Arc::clone(&self.gate),
            status: Arc::clone(&self.status),
            http,
            ids: Arc::clone(&self.ids),
            clock: Arc::clone(&self.clock),
            open_browser,
            connection: Arc::clone(&self.connection),
            client_version: self.client_version.clone(),
            loopback: self.loopback.clone(),
            client_metadata_url: self.client_metadata_url.clone(),
            refresh_locks: Arc::clone(&self.refresh_locks),
            publish: Arc::clone(&self.publish),
        }))
    }

    /// `mcpOAuthSignInStateFor`: Settings' stored view (an unreadable store needs a new sign-in).
    pub fn sign_in_state(&self, server: &McpServer) -> McpOAuthSignInState {
        read_mcp_oauth_sign_in_state(self.store.as_ref(), &server.id, Some(server)).unwrap_or(McpOAuthSignInState {
            authorized: false,
            needs_sign_in: true,
            has_session: true,
        })
    }

    /// `oauthProviderFor` + `makeTransport`: the Streamable HTTP transport of a background
    /// connection. It attaches stored tokens and refreshes them; a server without a usable sign-in
    /// fails with "sign-in required" instead of registering or opening a browser.
    pub fn remote_transport(
        &self,
        server: &McpServer,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Arc<McpHttpTransport>, McpError> {
        let Some(url) = server.url.clone() else { return Err(McpError::io("This MCP server needs a URL.")) };
        let runtime = self.runtime_for(server).map_err(McpError::io)?;
        let provider = background_provider(runtime, server, Some(Arc::clone(&is_current))).map_err(McpError::io)?;
        let auth: Arc<dyn HttpAuthProvider> = Arc::new(McpOAuthAuthProvider::new(Arc::new(provider)));
        let mut options = mcp_oauth_fetch_policy_options(server, &url, (self.fetch_for)());
        options.is_current = Some(is_current);
        let policy = McpFetchPolicy::new(options)?;
        Ok(McpHttpTransport::with_auth(url, policy, auth))
    }

    /// A child agent's OAuth transport (`makeTransport(server, isCurrent, { forceNoRedirect,
    /// registerCredentialRedactor })` in `mcp.ts`): the same stored-token background provider as
    /// [`Self::remote_transport`], with every token it sees handed to `observe_tokens` (the
    /// child's redactor) and its MCP requests sent through `wrap_fetch` (the bounded child fetch)
    /// under a `maximum_bytes` response cap.
    pub fn child_remote_transport(
        &self,
        server: &McpServer,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
        wrap_fetch: &dyn Fn(Arc<dyn McpFetch>) -> Arc<dyn McpFetch>,
        maximum_bytes: usize,
        observe_tokens: Option<crate::provider::TokenObserver>,
    ) -> Result<Arc<McpHttpTransport>, McpError> {
        let Some(url) = server.url.clone() else { return Err(McpError::io("This MCP server needs a URL.")) };
        let runtime = self.runtime_for(server).map_err(McpError::io)?;
        let provider = crate::provider::background_provider_with_observer(
            runtime,
            server,
            Some(Arc::clone(&is_current)),
            observe_tokens,
        )
        .map_err(McpError::io)?;
        let auth: Arc<dyn HttpAuthProvider> = Arc::new(McpOAuthAuthProvider::new(Arc::new(provider)));
        let mut options = mcp_oauth_fetch_policy_options(server, &url, wrap_fetch((self.fetch_for)()));
        options.is_current = Some(is_current);
        options.maximum_bytes = Some(maximum_bytes);
        let policy = McpFetchPolicy::new(options)?;
        Ok(McpHttpTransport::with_auth(url, policy, auth))
    }

    /// `mcpOAuthCredentialGeneration(serverId)`: bumped by every sign-in, sign-out and cleanup, so
    /// a child's credential revision changes when the server is reconnected or revoked.
    pub fn credential_generation(&self, server_id: &str) -> i64 {
        self.gate.snapshot(server_id).generation
    }

    /// `authorizeMcpServer`: Settings → Authorize. Opens the browser once, captures the code on
    /// the loopback, exchanges it, verifies the connection and stores the tokens.
    pub fn authorize(
        &self,
        server: &McpServer,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
        owner_signal: Option<AbortSignal>,
    ) -> Result<McpOAuthAuthorizationResult, ExplainedMcpOAuthFailure> {
        let runtime =
            self.runtime_for(server).map_err(|error| ExplainedMcpOAuthFailure { message: error, cause: None })?;
        authorize_mcp_server(
            &runtime,
            server,
            AuthorizeOptions { is_current: Some(is_current), owner_signal, reserved_operation: None },
        )
    }

    /// `cancelMcpAuthorization`: stop a sign-in waiting in the browser; whether one was waiting.
    pub fn cancel_authorization(&self, server_id: &str) -> bool {
        self.gate.cancel(server_id)
    }

    /// The sign-out half of `mcp:signOut` (`clearOAuth` under `suspendMcpOAuthOperations`):
    /// supersede background refresh writers, then clear the stored session inside the
    /// configuration publication, and clear the live auth failure.
    pub fn sign_out(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), String> {
        let suspended = self.gate.suspend(server_id);
        let result = (self.publish)(server_id, &mut || self.store.clear(server_id, is_current));
        suspended.release();
        result.map_err(|error| error.message().to_owned())?;
        self.status.clear_auth_failure(server_id);
        Ok(())
    }

    /// For the end of the app: waits at most `limit` until the tokens of every refresh on its way are saved,
    /// and sends no other. False when one is still without an answer. Blocks.
    pub fn finish_renewals(&self, limit: Duration) -> bool {
        self.refresh_locks.renewals.finish(limit)
    }

    /// Remove every stored credential of a deleted server (`mcp-credential-cleanup`'s OAuth half).
    pub fn forget(&self, server_id: &str) -> Result<(), String> {
        self.cancel_authorization(server_id);
        self.sign_out(server_id, &|| true)
    }
}
