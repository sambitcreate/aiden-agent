//! The stored browser sign-in of one MCP server (`packages/cli/src/mcp.ts` over
//! `main/services/mcp-oauth-session.ts`). A sign-in belongs to one server entry and to the address,
//! authorization server and client it was made with. For any other it counts as signed out, so a
//! token never goes out under another account.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aiden_mcp::secrets::is_mcp_field_secret_marker;
use aiden_mcp::server::{McpServer, mcp_oauth_metadata_url_for_server};
use aiden_mcp_oauth::cleanup::mcp_authority_connection_snapshot;
use aiden_mcp_oauth::client::{
    CodeExchangeRequest, DiscoveryOptions, McpOAuthClientMetadata, Pkce, authorization_request_url, discover_mcp_oauth,
    exchange_code, refresh_tokens, register_client, select_resource,
};
use aiden_mcp_oauth::hook::{SignInChallenge, challenge_resource_metadata_url};
use aiden_mcp_oauth::http::UreqHttp;
use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server as binding_for_server;
use aiden_mcp_oauth::metadata::{AuthorizationServerMetadata, DiscoveryState};
use aiden_mcp_oauth::renewals::{self, RENEWALS_AT_QUIT, Renewals};
use aiden_mcp_oauth::session::{
    ClientInformation, McpOAuthSession, OAuthTokens, mcp_oauth_sign_in_state, session_after_token_invalidation,
    session_for_mcp_authorization_attempt, session_matches_mcp_binding, session_with_refreshed_mcp_tokens,
    session_with_saved_mcp_tokens, usable_mcp_client_information,
};
use aiden_mcp_oauth::{McpOAuthFailure, explain_mcp_oauth_failure};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::super::credentials::{InsightCredentials, with_credential_writer_lease};
use super::super::state::http_request;
use super::super::{aj_to_sj, now_ms, sha256_hex, sj_to_aj};
use super::resolve_client_secret;

/// What [`current_sign_in`] tells a person who has to sign in, before the server's id.
pub(super) const SIGN_IN_FIRST: &str = "Sign in with aiden mcp login";
/// How long a refresh waits for another process's refresh of the same sign-in.
const REFRESH_LEASE_WAIT_MS: u64 = 30_000;
/// How long each request to an authorization server may take.
const OAUTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a server may take to refuse a request without a sign-in.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The refreshes of this process that are on their way.
static RENEWALS: Renewals = Renewals::new();

/// For the end of the process: waits a little for the tokens of every refresh on its way, because an
/// authorization server that took the old refresh token leaves no other sign-in. Blocks.
pub fn finish_renewals() {
    if !RENEWALS.finish(RENEWALS_AT_QUIT) {
        eprintln!("aiden: a connector's new sign-in did not come before Aiden ended.");
    }
}

fn text<'v>(server: &'v Value, key: &str) -> Option<&'v str> {
    server.get(key).and_then(Value::as_str)
}

/// Whether `server` is used through a browser sign-in.
pub(super) fn needs_sign_in(server: &Value) -> bool {
    server.get("oauth").is_some_and(|oauth| oauth == &Value::Bool(true) || oauth.is_object())
}

/// The entry of `credentials/insights.json` with a server's sign-in (`mcpCredentialId`).
pub fn mcp_credential_id(server: &Value) -> String {
    let id = text(server, "id").unwrap_or_default();
    let url = text(server, "url").unwrap_or("undefined");
    let metadata_url = server
        .get("authServerMetadataUrl")
        .map(|metadata_url| format!("\0{}", json!([metadata_url, null])))
        .unwrap_or_default();
    format!("mcp-{}", sha256_hex(format!("{id}\0{url}{metadata_url}").as_bytes()))
}

/// The entry development builds of this app used. It named only the address, so servers there
/// shared one sign-in. It is never read, only deleted.
fn shared_credential_id(server: &Value) -> String {
    let key = text(server, "url").filter(|url| !url.is_empty()).or_else(|| text(server, "id")).unwrap_or_default();
    format!("mcp-oauth-{}", &sha256_hex(key.as_bytes())[..32])
}

/// What a sign-in of `server` must have been made with (`mcpOAuthBindingForServer`).
///
/// # Errors
/// Returns an error for a server without a usable address.
pub fn mcp_oauth_binding_for_server(server: &Value) -> Result<String, String> {
    binding_for_server(&McpServer::from_value(&sj_to_aj(server)))
}

/// Deletes the sign-in of `server`.
pub(super) async fn delete_sign_in(agent_dir: &Path, server: &Value) -> Result<(), String> {
    InsightCredentials::new(agent_dir).delete(&mcp_credential_id(server)).await?;
    delete_shared_sign_in(agent_dir, server).await
}

/// Deletes what a development build stored for the address of `server`.
pub(super) async fn delete_shared_sign_in(agent_dir: &Path, server: &Value) -> Result<(), String> {
    let credentials = InsightCredentials::new(agent_dir);
    let shared = shared_credential_id(server);
    if credentials.list().await?.contains(&shared) { credentials.delete(&shared).await } else { Ok(()) }
}

/// The stored session of `server`, empty without one (`readOAuthSession`).
async fn stored_session(agent_dir: &Path, server: &Value) -> Result<McpOAuthSession, String> {
    let Some(stored) = InsightCredentials::new(agent_dir).read(&mcp_credential_id(server)).await? else {
        return Ok(McpOAuthSession::default());
    };
    McpOAuthSession::from_json_text(&stored).map_err(|_| {
        let id = text(server, "id").unwrap_or_default();
        format!(
            "Aiden could not read the saved sign-in for MCP server {id} in credentials/insights.json. Run aiden mcp login {id} again."
        )
    })
}

/// The session and tokens to use for `server` now.
///
/// # Errors
/// Returns what to do when nobody signed in, or when the sign-in was made with another address,
/// authorization server or client.
pub(super) async fn current_sign_in(
    agent_dir: &Path,
    server: &Value,
) -> Result<(McpOAuthSession, OAuthTokens), String> {
    let binding = mcp_oauth_binding_for_server(server)?;
    let session = stored_session(agent_dir, server).await?;
    match session.tokens.clone().filter(|_| mcp_oauth_sign_in_state(&session, Some(&binding)).authorized) {
        Some(tokens) => Ok((session, tokens)),
        None => Err(sign_in_first(server)),
    }
}

fn sign_in_first(server: &Value) -> String {
    format!("{SIGN_IN_FIRST} {}.", text(server, "id").unwrap_or_default())
}

/// Which sign-in `session` is: a refresh keeps it, a new sign-in changes it (`oauthIncarnation`).
pub(super) fn incarnation(session: &McpOAuthSession) -> String {
    session.grant_id.clone().unwrap_or_else(|| {
        let client = session.client_information.as_ref().map(|client| aiden_json::to_string(&client.to_value()));
        sha256_hex(client.as_deref().unwrap_or("null").as_bytes())
    })
}

/// The session a new sign-in fills in place of the last one, with the scopes that one was granted. One
/// that can't be read is replaced: signing in again is how a person mends it.
pub(super) async fn sign_in_attempt(agent_dir: &Path, server: &Value) -> Result<McpOAuthSession, String> {
    let binding = mcp_oauth_binding_for_server(server)?;
    let last = stored_session(agent_dir, server).await.unwrap_or_default();
    Ok(session_for_mcp_authorization_attempt(&last, &binding, uuid::Uuid::new_v4().to_string()))
}

/// Saves a finished sign-in in place of the last one: `session` with the `tokens` it received.
pub(super) async fn save_sign_in(
    agent_dir: &Path,
    server: &Value,
    session: &McpOAuthSession,
    tokens: &OAuthTokens,
) -> Result<(), String> {
    let binding = mcp_oauth_binding_for_server(server)?;
    let session = session_with_saved_mcp_tokens(session, &binding, tokens, None, now_ms() as f64);
    InsightCredentials::new(agent_dir).write(&mcp_credential_id(server), &session.to_json_text()).await?;
    delete_shared_sign_in(agent_dir, server).await
}

/// Renews the tokens of `server` after it refused `refused`, once across all `aiden` processes: one
/// that waited finds the tokens the other saved. A sign-in or sign-out meanwhile is left alone.
/// `challenge` is the `www-authenticate` header of the refusal.
///
/// It runs to its end when nobody waits for it any more, by a stop or a limit: the authorization server
/// may have taken the old refresh token already, so the new one has to be saved.
///
/// # Errors
/// Returns [`SIGN_IN_FIRST`] when only a person can help. After any other error the sign-in is as
/// it was, and its token may still be good.
pub(super) async fn refresh_sign_in(
    agent_dir: &Path,
    server: &Value,
    refused: &str,
    challenge: Option<&str>,
) -> Result<(), String> {
    let (agent_dir, server) = (agent_dir.to_path_buf(), server.clone());
    let (refused, challenge) = (refused.to_owned(), challenge.map(str::to_owned));
    let (done, answer) = tokio::sync::oneshot::channel();
    // On a thread of its own: a turn's connections have a runtime that ends with them, and every task on
    // it.
    let thread = std::thread::Builder::new().name("aiden-mcp-sign-in".to_owned());
    let renewing = move || {
        let renewed = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime.block_on(renew_sign_in(&agent_dir, &server, &refused, challenge.as_deref())),
            Err(error) => Err(error.to_string()),
        };
        // Nobody may wait for it any more.
        drop(done.send(renewed));
    };
    let _detached = thread.spawn(renewing).map_err(|error| error.to_string())?;
    answer.await.map_err(|_| "The sign-in could not be renewed.".to_owned())?
}

async fn renew_sign_in(agent_dir: &Path, server: &Value, refused: &str, challenge: Option<&str>) -> Result<(), String> {
    let credential_id = mcp_credential_id(server);
    let lease = agent_dir.join("credentials").join(format!("{credential_id}-refresh"));
    with_credential_writer_lease(&lease, REFRESH_LEASE_WAIT_MS, || async {
        let binding = mcp_oauth_binding_for_server(server)?;
        let (session, current) = current_sign_in(agent_dir, server).await?;
        if current.access_token != refused {
            return Ok(());
        }
        let refresh_token =
            current.refresh_token.filter(|token| !token.is_empty()).ok_or_else(|| sign_in_first(server))?;
        let client = match configured_client(agent_dir, server).await? {
            Some(client) => client,
            None => match usable_mcp_client_information(session.client_information.as_ref(), now_ms() as f64) {
                Some(client) => client,
                // The secret of the registration has ended: only a sign-in registers again.
                None if session.client_information.is_some() => {
                    return end_sign_in(agent_dir, server, &session, false).await;
                }
                // Nobody to renew them for: nothing is sent, and nothing is lost.
                None => return Err(sign_in_first(server)),
            },
        };
        let renewal = Renewal {
            server: McpServer::from_value(&sj_to_aj(server)),
            resource_metadata_url: challenge.and_then(challenge_resource_metadata_url),
            client,
            refresh_token: refresh_token.clone(),
        };
        // `_on_its_way` is held until the tokens are saved.
        let (_on_its_way, answer) =
            tokio::task::spawn_blocking(move || renewal.send()).await.map_err(|error| error.to_string())?;
        let mut renewed = match answer {
            Ok(renewed) => renewed,
            Err(failure) if failure.ends_sign_in() => {
                let client_ended = matches!(failure.code(), Some("invalid_client" | "unauthorized_client"));
                return end_sign_in(agent_dir, server, &session, client_ended).await;
            }
            Err(failure) => return Err(explain_mcp_oauth_failure(&failure).message),
        };
        // An answer without a new refresh token, or without a scope, keeps the old one in use.
        renewed.refresh_token = renewed.refresh_token.or(Some(refresh_token));
        renewed.scope = renewed.scope.or(current.scope);
        let observed = session.observed_tokens();
        InsightCredentials::new(agent_dir)
            .update(&credential_id, move |stored| {
                let stored = stored?;
                let next = McpOAuthSession::from_json_text(stored)
                    .ok()
                    .filter(|session| session_matches_mcp_binding(session, &binding))
                    .and_then(|session| {
                        let now = now_ms() as f64;
                        session_with_refreshed_mcp_tokens(&session, &binding, observed.as_ref(), &renewed, None, now)
                    });
                Some(next.map_or_else(|| stored.to_owned(), |session| session.to_json_text()))
            })
            .await
    })
    .await
}

/// The client `server` names itself, which a session never stores (`configuredClient`).
pub(super) async fn configured_client(agent_dir: &Path, server: &Value) -> Result<Option<ClientInformation>, String> {
    let Some(id) = text(server, "oauthClientId").map(str::trim).filter(|id| !id.is_empty()) else { return Ok(None) };
    let client_secret = resolve_client_secret(agent_dir, server).await?;
    Ok(Some(ClientInformation { client_secret, ..ClientInformation::new(id) }))
}

/// What a sign-in stores of `client`: of one that `server` names itself, only the name.
pub(super) fn stored_client(server: &Value, client: ClientInformation) -> ClientInformation {
    let own = text(server, "oauthClientId").is_some_and(|id| !id.trim().is_empty());
    if own { ClientInformation::new(client.client_id) } else { client }
}

/// Deletes the tokens of `ended`, and with `client_ended` its registration too, then asks for a new
/// sign-in. One that was stored meanwhile stays and is used (`invalidateCredentials`).
async fn end_sign_in(
    agent_dir: &Path,
    server: &Value,
    ended: &McpOAuthSession,
    client_ended: bool,
) -> Result<(), String> {
    let ended = ended.observed_tokens();
    InsightCredentials::new(agent_dir)
        .update(&mcp_credential_id(server), move |stored| {
            let stored = stored?;
            let next = McpOAuthSession::from_json_text(stored)
                .ok()
                .and_then(|session| session_after_token_invalidation(&session, ended.as_ref(), now_ms() as f64));
            let Some(mut next) = next else { return Some(stored.to_owned()) };
            if client_ended {
                next.client_information = None;
                next.code_verifier = None;
                next.rejected_refresh = None;
            }
            Some(next.to_json_text())
        })
        .await?;
    current_sign_in(agent_dir, server).await.map(|_| ())
}

/// One refresh, as Pi's `runFlow` sends it.
struct Renewal {
    server: McpServer,
    resource_metadata_url: Option<String>,
    client: ClientInformation,
    refresh_token: String,
}

impl Renewal {
    /// Finds the authorization server and asks it for new tokens. The first part of the answer is held until
    /// they are saved. Blocks.
    fn send(&self) -> (Option<renewals::Renewal<'static>>, Result<OAuthTokens, McpOAuthFailure>) {
        let found = match discover(&self.server, self.resource_metadata_url.clone()) {
            Ok(found) => found,
            Err(failure) => return (None, Err(failure)),
        };
        let Some(on_its_way) = RENEWALS.begin() else {
            return (None, Err(McpOAuthFailure::plain("Aiden is stopping.")));
        };
        (Some(on_its_way), self.ask(&found))
    }

    fn ask(&self, found: &Discovered) -> Result<OAuthTokens, McpOAuthFailure> {
        let Discovered { http, authority, state, resource } = found;
        refresh_tokens(
            http,
            &authority.token_endpoint,
            &self.client,
            &authority.token_endpoint_auth_methods(),
            &self.refresh_token,
            resource.as_deref(),
            OAUTH_REQUEST_TIMEOUT,
        )
        .map_err(|failure| failure.from_guessed_address(state.is_guessed()))
    }
}

/// Where the sign-in of a connector is made and renewed.
pub(super) struct Discovered {
    http: UreqHttp,
    authority: AuthorizationServerMetadata,
    /// What was found, and where. Without a document of the server, its addresses are a guess.
    pub(super) state: DiscoveryState,
    /// The `resource` the tokens are for, when the connector describes one.
    resource: Option<String>,
}

impl Discovered {
    /// The page where a person signs in.
    ///
    /// # Errors
    /// Returns an error when the server's address for it is none.
    pub(super) fn authorization_page(
        &self,
        client_id: &str,
        redirect_uri: &str,
        state: &str,
        pkce: &Pkce,
        scope: Option<&str>,
    ) -> Result<url::Url, String> {
        let (page, resource) = (&self.authority.authorization_endpoint, self.resource.as_deref());
        authorization_request_url(page, client_id, redirect_uri, state, &pkce.challenge, scope, resource)
            .map_err(|failure| explain_mcp_oauth_failure(&failure).message)
    }
}

/// Runs one step of a sign-in, which blocks on the network.
async fn step<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, McpOAuthFailure> + Send + 'static,
) -> Result<T, String> {
    let done = tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())?;
    done.map_err(|failure| explain_mcp_oauth_failure(&failure).message)
}

/// Registers Aiden as `name` with the authorization server, for the `scope` it will ask for. The answer is
/// kept whole: a refresh needs to know how this client proves itself, and until when.
///
/// # Errors
/// Returns why the server registered nobody.
pub(super) async fn register(
    found: &Arc<Discovered>,
    name: &str,
    redirect_uri: &str,
    scope: Option<&str>,
) -> Result<ClientInformation, String> {
    let endpoint = found
        .authority
        .registration_endpoint
        .clone()
        .ok_or_else(|| "OAuth server does not support dynamic client registration.".to_owned())?;
    let (found, scope) = (Arc::clone(found), scope.map(str::to_owned));
    let client = McpOAuthClientMetadata::new(Some(name), redirect_uri);
    step(move || register_client(&found.http, &endpoint, &client, scope.as_deref(), OAUTH_REQUEST_TIMEOUT)).await
}

/// Exchanges the browser's `code` for tokens.
///
/// # Errors
/// Returns why the server gave none.
pub(super) async fn exchange(
    found: &Arc<Discovered>,
    client: ClientInformation,
    code: String,
    redirect_uri: String,
    verifier: String,
) -> Result<OAuthTokens, String> {
    let found = Arc::clone(found);
    step(move || {
        let request = CodeExchangeRequest {
            code: &code,
            redirect_uri: &redirect_uri,
            verifier: &verifier,
            resource: found.resource.as_deref(),
        };
        let methods = found.authority.token_endpoint_auth_methods();
        exchange_code(&found.http, &found.authority.token_endpoint, &client, &methods, &request, OAUTH_REQUEST_TIMEOUT)
    })
    .await
}

/// Finds the authorization server of `server`, for a sign-in and for each renewal: a sign-in with a
/// server that a renewal cannot find would end with its first token. `resource_metadata_url` is the
/// place a 401 named. Blocks.
fn discover(server: &McpServer, resource_metadata_url: Option<String>) -> Result<Discovered, McpOAuthFailure> {
    let service_url = server.url.as_deref().unwrap_or_default();
    let mut service_headers = server.headers.clone();
    service_headers.retain(|_, value| !is_mcp_field_secret_marker(value));
    let http = UreqHttp::with_service_headers(service_url, service_headers.clone())?;
    let options = DiscoveryOptions {
        service_url,
        service_headers,
        metadata_url: mcp_oauth_metadata_url_for_server(server).map_err(McpOAuthFailure::plain)?,
        resource_metadata_url,
        timeout: OAUTH_REQUEST_TIMEOUT,
        is_current: None,
    };
    let state = discover_mcp_oauth(&http, &options)?;
    let resource = select_resource(service_url, state.resource_metadata.as_ref())?;
    let authority = state.authorization_server()?;
    Ok(Discovered { http, authority, state, resource })
}

/// The authorization server a person signs in to for `server`, and the scope to ask it for.
///
/// # Errors
/// Returns why there is none that Aiden can use.
pub(super) async fn authorization_server(server: &Value) -> Result<(Arc<Discovered>, Option<String>), String> {
    let server = McpServer::from_value(&sj_to_aj(server));
    let service_url = server.url.clone().ok_or_else(|| "MCP OAuth server is missing url.".to_owned())?;
    // The refusal of a request without a sign-in may name the place of the resource metadata, and a scope.
    let json = [("content-type".to_owned(), "application/json".to_owned())];
    let cancel = CancellationToken::new();
    let refusal = http_request("POST", &service_url, &json, b"{}".to_vec(), PROBE_TIMEOUT, false, &cancel).await;
    let header = refusal.ok().and_then(|refusal| refusal.headers.get("www-authenticate").cloned());
    let challenge =
        SignInChallenge::from_header(header.as_deref(), &service_url).map_err(|error| error.message().to_owned())?;
    let named = challenge.resource_metadata_url.clone();
    let found = step(move || discover(&server, named)).await?;
    let wanted = challenge.wanted_scope(found.state.resource_metadata.as_ref());
    Ok((Arc::new(found), wanted))
}

/// What a Bot's permission for `server` stands on (`mcpCredentialSignature`): its connection and its
/// sign-in. A token refresh or another name keeps it.
///
/// # Errors
/// Returns an error if the credential store cannot be read.
pub async fn mcp_credential_signature(agent_dir: &Path, server: &Value) -> Result<String, String> {
    let sign_in = if needs_sign_in(server) {
        let stored = InsightCredentials::new(agent_dir).read(&mcp_credential_id(server)).await?;
        match stored.map(|stored| McpOAuthSession::from_json_text(&stored)) {
            None => json!("absent"),
            Some(Err(_)) => json!("unreadable"),
            Some(Ok(session)) => {
                let binding = mcp_oauth_binding_for_server(server).ok();
                let signed_in = mcp_oauth_sign_in_state(&session, binding.as_deref()).authorized;
                json!({ "signedIn": signed_in, "incarnation": incarnation(&session) })
            }
        }
    } else {
        Value::Null
    };
    let connection = mcp_authority_connection_snapshot(&McpServer::from_value(&sj_to_aj(server))).to_value();
    Ok(sha256_hex(json!({ "connection": aj_to_sj(&connection), "oauth": sign_in }).to_string().as_bytes()))
}
