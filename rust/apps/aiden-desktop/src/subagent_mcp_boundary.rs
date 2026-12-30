//! A child agent's MCP connection boundary (TS `mcp.ts` `makeTransport(server, isCurrent,
//! { forceNoRedirect, registerCredentialRedactor })`, `resolveAuth`, and
//! `subagent-mcp-credential-production.ts`):
//!
//! - child MCP HTTP goes through `createBoundedSubagentMcpFetch` (redirects are an error and the
//!   raw body is byte-counted against [`MAX_SUBAGENT_MCP_RAW_RESPONSE_BYTES`] before any JSON or
//!   SSE parse), under the same response cap;
//! - an OAuth server attaches the stored-token background provider, and every token it sees is
//!   handed to the child's credential redactor (`createSubagentMcpOAuthTokenObserver`);
//! - the connection's credentials resolve from the real stores: sealed header/env values and
//!   preset API keys from secure storage (`resolveMcpConnectionCredentials`), the OAuth session
//!   from `mcp-oauth.json`, and the OAuth credential generation from the sign-in gate, so a
//!   reconnect or revoke changes the child's credential revision.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use aiden_chat_orchestration::mcp::controls::{McpSecretStore, resolve_stored_field_secrets};
use aiden_mcp::credentials::McpConnectionCredentialDependencies;
use aiden_mcp::fetch_policy::{
    FetchBody, FetchHeaders, FetchResponse, FetchSend, McpFetch, McpFetchPolicy, McpFetchPolicyOptions, RedirectMode,
    SystemFetch,
};
use aiden_mcp::http_transport::McpHttpTransport;
use aiden_mcp::presets::McpPresetHost;
use aiden_mcp::rpc::{McpError, McpFuture, Transport};
use aiden_mcp::server::McpServer;
use aiden_mcp_oauth::app::McpOAuthServices;
use aiden_subagent_tools::mcp::bounded_fetch::{
    BoundedByteStream, BoundedFetchFn, BoundedFetchInit, BoundedFetchResponse, FetchRedirectPolicy,
    MAX_SUBAGENT_MCP_RAW_RESPONSE_BYTES, ReadChunkFuture, create_bounded_subagent_mcp_fetch,
};
use aiden_subagent_tools::mcp::client_core::MakeTransportOptions;
use aiden_subagent_tools::mcp::credential_core::{
    McpOAuthClientInfo, McpOAuthSessionSnapshot, SubagentMcpCredentialSources, create_subagent_mcp_oauth_token_observer,
};

/// The stores a child's MCP credentials come from, installed once the app has them.
#[derive(Clone, Default)]
pub struct ChildMcpCredentials {
    /// Secure storage for sealed connector values and preset keys (`secrets`).
    pub secrets: Option<Arc<dyn McpSecretStore>>,
    /// Browser sign-in (`mcp-oauth.ts`): the session store and the sign-in generation gate.
    pub oauth: Option<Arc<McpOAuthServices>>,
}

/// Shared between the read host, the inventory discovery and the app, which sets it.
pub type SharedChildMcpCredentials = Arc<OnceLock<ChildMcpCredentials>>;

fn installed(shared: &SharedChildMcpCredentials) -> ChildMcpCredentials {
    shared.get().cloned().unwrap_or_default()
}

/// `resolveStoredMcpFieldSecrets`: sealed header/env values come back only for the connection; a
/// marker without a store is refused, never sent.
fn field_secrets(secrets: Option<&Arc<dyn McpSecretStore>>, server: &McpServer) -> Result<McpServer, String> {
    match secrets {
        Some(store) => resolve_stored_field_secrets(store.as_ref(), server),
        None if aiden_mcp::secrets::mcp_field_secret_markers(server).is_empty() => Ok(server.clone()),
        None => Err("This connector’s saved values are in secure storage, which isn’t available here.".to_owned()),
    }
}

/// `secrets.getOrBindLegacyProviderKey(presetSecretId(configured.id), binding)`.
fn preset_key(secrets: Option<&Arc<dyn McpSecretStore>>, server: &McpServer, binding: &str) -> Option<String> {
    secrets?.legacy_provider_key(&aiden_mcp::presets::preset_secret_id(&server.id), binding)
}

/// `resolveAuth(server, isCurrent)` for a child connection (`resolveMcpConnectionCredentials`).
struct ChildCredentialDeps {
    credentials: ChildMcpCredentials,
    active: Arc<dyn Fn() -> bool + Send + Sync>,
}

#[async_trait::async_trait]
impl McpConnectionCredentialDependencies for ChildCredentialDeps {
    /// Children reach remote servers only; no local launch is ever approved for them.
    async fn is_launch_approved(&self, _server: &McpServer) -> bool {
        false
    }

    async fn is_mac_app_open(&self, _preset: &aiden_mcp::catalog::ConnectorCatalogEntry) -> bool {
        false
    }

    async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
        field_secrets(self.credentials.secrets.as_ref(), server)
    }

    async fn preset_key(&self, server: &McpServer, binding: &str) -> Option<String> {
        preset_key(self.credentials.secrets.as_ref(), server, binding)
    }

    fn is_current(&self) -> bool {
        (self.active)()
    }

    fn missing_key(&self, preset_name: &str) -> String {
        format!("{preset_name} needs an API key — add one in Settings → Skills & Connectors → Connectors.")
    }

    fn host(&self) -> McpPresetHost {
        McpPresetHost::current()
    }
}

/// `resolveAuth` for a child: provider-authenticated servers are refused; the rest resolve their
/// sealed values and preset key from the real stores.
pub async fn resolve_child_auth(
    shared: &SharedChildMcpCredentials,
    server: &McpServer,
    active: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<McpServer, String> {
    if server.auth_provider.is_some() {
        return Err("Provider-authenticated MCP is unavailable to child agents.".to_owned());
    }
    let deps = ChildCredentialDeps { credentials: installed(shared), active };
    aiden_mcp::credentials::resolve_mcp_connection_credentials(server, &deps).await
}

/// `resolveProductionSubagentMcpCredentialBoundary`'s sources over the real stores.
pub fn child_credential_sources(
    shared: &SharedChildMcpCredentials,
    revision_key: Vec<u8>,
) -> SubagentMcpCredentialSources {
    let credentials = installed(shared);
    let field = credentials.secrets.clone();
    let preset = credentials.secrets.clone();
    let sessions = credentials.oauth.clone();
    let generations = credentials.oauth.clone();
    SubagentMcpCredentialSources {
        revision_key,
        resolve_field_secrets: Arc::new(move |server| {
            let resolved = field_secrets(field.as_ref(), server);
            Box::pin(async move { resolved })
        }),
        preset_key: Arc::new(move |server, binding| {
            let key = preset_key(preset.as_ref(), server, &binding);
            Box::pin(async move { Ok(key) })
        }),
        // `mcpOAuthStore.get(configured.id, ...)`: an unreadable store fails the boundary.
        oauth_session: Arc::new(move |server| {
            let session = match &sessions {
                Some(oauth) => oauth.store().get(&server.id, &|| true).map(|session| session_snapshot(&session)),
                None => Ok(McpOAuthSessionSnapshot::default()),
            };
            Box::pin(async move { session.map_err(|error| error.to_string()) })
        }),
        // `mcpOAuthCredentialGeneration`.
        oauth_generation: Arc::new(move |server_id| {
            generations.as_ref().map_or(0, |oauth| u64::try_from(oauth.credential_generation(server_id)).unwrap_or(0))
        }),
    }
}

fn session_snapshot(session: &aiden_mcp_oauth::session::McpOAuthSession) -> McpOAuthSessionSnapshot {
    McpOAuthSessionSnapshot {
        authorization_binding: session.authorization_binding.clone(),
        code_verifier: session.code_verifier.clone(),
        client_information: session.client_information.as_ref().map(|client| McpOAuthClientInfo {
            client_id: Some(client.client_id.clone()),
            client_secret: client.client_secret.clone(),
        }),
        tokens: session.tokens.as_ref().and_then(|tokens| tokens.to_value().as_object().cloned()),
    }
}

/// `makeTransport(server, isCurrent, options)` for a child connection.
pub fn make_child_transport(
    shared: &SharedChildMcpCredentials,
    server: &McpServer,
    active: Arc<dyn Fn() -> bool + Send + Sync>,
    options: MakeTransportOptions,
) -> Result<Arc<dyn Transport>, String> {
    let url = server
        .url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| "Subagent MCP requires a remote server URL.".to_owned())?;
    aiden_mcp::presets::assert_mcp_preset_server(server, &McpPresetHost::current())?;
    if server.auth_provider.is_some() && options.force_no_redirect {
        return Err("Provider-authenticated MCP is unavailable to child agents.".to_owned());
    }
    let bounded = options.force_no_redirect;
    let maximum_bytes = bounded.then_some(MAX_SUBAGENT_MCP_RAW_RESPONSE_BYTES);
    let wrap = move |fetch: Arc<dyn McpFetch>| -> Arc<dyn McpFetch> {
        if bounded { Arc::new(BoundedSubagentMcpFetch::new(fetch, MAX_SUBAGENT_MCP_RAW_RESPONSE_BYTES)) } else { fetch }
    };
    if server.oauth {
        let oauth = installed(shared).oauth.ok_or_else(|| {
            "Authorize this server in Settings → Skills & Connectors → Connectors before connecting.".to_owned()
        })?;
        // `createSubagentMcpOAuthTokenObserver(registerCredentialRedactor)`.
        let register = Arc::clone(&options.register_credential_redactor);
        let observe = create_subagent_mcp_oauth_token_observer(move |redactor| register(redactor));
        let observer: aiden_mcp_oauth::provider::TokenObserver = Arc::new(move |tokens| {
            if let Some(object) = tokens.to_value().as_object() {
                drop(observe(object));
            }
        });
        let transport = oauth
            .child_remote_transport(
                server,
                active,
                &wrap,
                maximum_bytes.unwrap_or(aiden_mcp::fetch_policy::MAX_MCP_RESPONSE_BYTES),
                Some(observer),
            )
            .map_err(|error| error.to_string())?;
        return Ok(transport);
    }
    let mut policy_options = McpFetchPolicyOptions::new(url, wrap(SystemFetch::new()));
    for (name, value) in &server.headers {
        policy_options.service_headers.set(name.clone(), value.clone());
    }
    policy_options.is_current = Some(active);
    policy_options.maximum_bytes = maximum_bytes;
    let policy = McpFetchPolicy::new(policy_options).map_err(|error| error.to_string())?;
    Ok(McpHttpTransport::new(url, policy))
}

/// `createBoundedSubagentMcpFetch(send)` as the MCP fetch policy's transport: each request runs
/// through the ported bounded fetch, which forces `redirect: "error"` and byte-counts the body.
pub struct BoundedSubagentMcpFetch {
    inner: Arc<dyn McpFetch>,
    maximum_bytes: usize,
}

impl BoundedSubagentMcpFetch {
    /// Bounds `inner`'s responses at `maximum_bytes`.
    pub fn new(inner: Arc<dyn McpFetch>, maximum_bytes: usize) -> Self {
        Self { inner, maximum_bytes }
    }
}

impl McpFetch for BoundedSubagentMcpFetch {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async move {
            let inner = Arc::clone(&self.inner);
            let template = request.clone();
            let raw: BoundedFetchFn = Arc::new(move |url: String, init: BoundedFetchInit| {
                let inner = Arc::clone(&inner);
                let mut send = template.clone();
                send.url = url;
                if init.redirect == Some(FetchRedirectPolicy::Error) {
                    send.redirect = RedirectMode::Error;
                }
                Box::pin(async move {
                    let response = inner.fetch(send).await.map_err(|error| error.to_string())?;
                    Ok(BoundedFetchResponse {
                        status: response.status,
                        status_text: response.status_text.clone(),
                        headers: response.headers.entries().iter().cloned().collect::<BTreeMap<String, String>>(),
                        body: response.body.map(|body| Arc::new(FetchBodyStream(body)) as Arc<dyn BoundedByteStream>),
                    })
                })
            });
            let bounded = create_bounded_subagent_mcp_fetch(raw, self.maximum_bytes).map_err(McpError::io)?;
            let init = BoundedFetchInit {
                method: Some(request.method.clone()),
                headers: BTreeMap::new(),
                body: request.body.clone(),
                redirect: None,
            };
            let response = bounded(request.url.clone(), init).await.map_err(McpError::io)?;
            Ok(FetchResponse {
                status: response.status,
                status_text: response.status_text,
                headers: FetchHeaders::from_pairs(response.headers),
                body: response.body.map(|body| Arc::new(BoundedStreamBody(body)) as Arc<dyn FetchBody>),
            })
        })
    }

    fn pins_sockets(&self) -> bool {
        self.inner.pins_sockets()
    }
}

/// A transport body read as the bounded fetch's byte stream.
struct FetchBodyStream(Arc<dyn FetchBody>);

impl BoundedByteStream for FetchBodyStream {
    fn read_chunk(&self) -> ReadChunkFuture<'_> {
        Box::pin(async move { self.0.next_chunk().await.map_err(|error| error.to_string()) })
    }

    fn cancel(&self, reason: Option<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        self.0.cancel(McpError::io(reason.unwrap_or_else(|| "cancelled".to_owned())));
        Box::pin(async {})
    }
}

/// The bounded fetch's counted stream read back as a transport body.
struct BoundedStreamBody(Arc<dyn BoundedByteStream>);

impl FetchBody for BoundedStreamBody {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        Box::pin(async move { self.0.read_chunk().await.map_err(McpError::io) })
    }

    fn cancel(&self, reason: McpError) {
        // The counted stream's cancel only forwards to the transport body's synchronous cancel.
        let _settled = futures_util::FutureExt::now_or_never(self.0.cancel(Some(reason.to_string())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BigBody;

    impl McpFetch for BigBody {
        fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
            Box::pin(async move {
                assert_eq!(request.redirect, RedirectMode::Error, "a child request never follows a redirect");
                Ok(FetchResponse::bytes(200, vec![b'x'; MAX_SUBAGENT_MCP_RAW_RESPONSE_BYTES + 1]))
            })
        }
    }

    fn send() -> FetchSend {
        FetchSend {
            url: "https://mcp.example.test/mcp".to_owned(),
            method: "POST".to_owned(),
            headers: FetchHeaders::new(),
            body: Some(b"{}".to_vec()),
            redirect: RedirectMode::Manual,
            signal: aiden_mcp::rpc::AbortSignal::new(),
            addresses: Vec::new(),
            timeout: None,
        }
    }

    #[tokio::test]
    async fn a_child_response_over_256_kib_fails_before_it_is_parsed() {
        let fetch = BoundedSubagentMcpFetch::new(Arc::new(BigBody), MAX_SUBAGENT_MCP_RAW_RESPONSE_BYTES);
        let response = fetch.fetch(send()).await.expect("headers arrive");
        let error = response.read_all().await.expect_err("the body is cut off");
        assert!(error.to_string().contains("exceeded the subagent transport limit"), "{error}");
    }
}
