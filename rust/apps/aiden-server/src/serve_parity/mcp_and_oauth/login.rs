//! `aiden mcp login`: the browser sign-in of one MCP server (`mcpLogin` in `packages/cli/src/mcp.ts`,
//! which runs the desktop's `authorizeMcpServerWithRuntime`).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aiden_mcp::server::McpServer;
use aiden_mcp_oauth::client::Pkce;
use aiden_mcp_oauth::session::{
    CallbackResult, McpOAuthAuthorizationFlow, clear_mcp_step_up_scope, mcp_interactive_authorization_scope,
};
use aiden_remote_crypto::{OsRandom, RandomSource};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::super::{hex_encode, sj_to_aj};
use super::{McpOAuthLoopback, cli_mcp_oauth_loopback, sign_in};

/// Options for [`mcp_login`].
#[derive(Clone, Default)]
pub struct McpLoginOptions {
    /// Optional callback invoked with the authorization URL (defaults to printing instructions).
    pub open_browser: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// Optional custom loopback callback binding & timeout.
    pub loopback: Option<McpOAuthLoopback>,
}

fn random_hex(bytes: usize) -> Result<String, String> {
    OsRandom.bytes(bytes).map(|bytes| hex_encode(&bytes)).map_err(|error| error.to_string())
}

async fn answer(socket: &mut tokio::net::TcpStream, status: &str, kind: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    let _ignored = socket.write_all(response.as_bytes()).await;
    let _ignored = socket.shutdown().await;
}

/// Performs MCP OAuth PKCE sign-in (with RFC 8414 / OIDC discovery, issuer verification,
/// HTTPS enforcement, DCR or pre-registered confidential client, and encrypted credential storage).
/// It asks for the scope and the resource that the server names, and for the scopes it had before.
///
/// # Errors
/// Returns an error if discovery, registration, callback validation, or token exchange fails.
pub async fn mcp_login(agent_dir: &Path, server: &Value, options: McpLoginOptions) -> Result<Value, String> {
    let configured = sign_in::configured_client(agent_dir, server).await?;
    let mut session = sign_in::sign_in_attempt(agent_dir, server).await?;
    let (found, wanted) = sign_in::authorization_server(server).await?;
    let mcp_server = McpServer::from_value(&sj_to_aj(server));
    let service_url = mcp_server.url.as_deref();

    let loopback = options.loopback.unwrap_or_else(|| cli_mcp_oauth_loopback(server, None));
    let listener = aiden_core::spawn_lock::bind_nonblocking(("127.0.0.1", loopback.port))
        .and_then(tokio::net::TcpListener::from_std)
        .map_err(|e| format!("Cannot bind OAuth loopback listener: {e}"))?;
    let bound_port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = if loopback.port == 0 {
        format!("http://127.0.0.1:{bound_port}/callback")
    } else {
        loopback.redirect_uri.clone()
    };

    let client = match configured {
        Some(client) => client,
        None => {
            let name = aiden_mcp::presets::mcp_oauth_client_name_for_server(&mcp_server);
            sign_in::register(&found, name, &redirect_uri, wanted.as_deref()).await?
        }
    };

    let pkce = Pkce::for_verifier(random_hex(32)?);
    let mut flow = McpOAuthAuthorizationFlow::with_state(service_url, random_hex(16)?);
    flow.save_discovery(&found.state)?;
    let granted = mcp_interactive_authorization_scope(service_url, session.granted_scope.as_deref());
    let page = found.authorization_page(&client.client_id, &redirect_uri, &flow.state, &pkce, wanted.as_deref())?;
    let page = flow.authorization_url(&page, granted.as_deref())?;
    if let Some(open) = options.open_browser {
        open(page.to_string());
    } else {
        eprintln!("Open this URL to sign in:\n{page}");
    }

    let code = wait_for_code(&listener, bound_port, &mut flow, loopback.timeout_ms).await?;
    let mut tokens = sign_in::exchange(&found, client.clone(), code, redirect_uri, pkce.verifier).await?;
    // An answer without a scope grants what was asked for (RFC 6749 §5.1).
    tokens.scope = tokens.scope.filter(|scope| !scope.is_empty()).or_else(|| flow.requested_scope.clone());
    // A configured client's secret stays in its own entry, where `mcp add` can replace it.
    session.client_information = Some(sign_in::stored_client(server, client));
    sign_in::save_sign_in(agent_dir, server, &session, &tokens).await?;
    clear_mcp_step_up_scope(service_url);
    Ok(json!({ "authorized": true }))
}

/// Waits up to `timeout_ms` for the browser to come back with a code for `flow`. A request that is not
/// the answer to this sign-in (another state or issuer) gets a 400 and ends nothing.
async fn wait_for_code(
    listener: &tokio::net::TcpListener,
    port: u16,
    flow: &mut McpOAuthAuthorizationFlow,
    timeout_ms: u64,
) -> Result<String, String> {
    let overall_deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms.max(1_000));
    // A browser may open a connection it never uses, so each is read on its own.
    let mut readers = tokio::task::JoinSet::new();
    loop {
        let next = async {
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (mut sock, _) = accepted.map_err(|e| format!("Callback accept failed: {e}"))?;
                        readers.spawn(async move {
                            let mut buf = vec![0u8; 8192];
                            let n = sock.read(&mut buf).await.unwrap_or(0);
                            buf.truncate(n);
                            (sock, buf)
                        });
                    }
                    Some(Ok(request)) = readers.join_next() => return Ok::<_, String>(request),
                }
            }
        };
        let (mut sock, buf) = tokio::time::timeout_at(overall_deadline, next)
            .await
            .map_err(|_| "Timed out waiting for OAuth sign-in callback.".to_owned())??;
        let request = String::from_utf8_lossy(&buf);
        let path = request.lines().next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or("/");
        let result = url::Url::parse(&format!("http://127.0.0.1:{port}{path}"))
            .map_err(|error| error.to_string())
            .and_then(|callback| flow.callback(&callback));
        match result {
            Ok(CallbackResult::Code(code)) => {
                let page = "<html><body><h1>Connected</h1><p>You may close this window.</p></body></html>";
                answer(&mut sock, "200 OK", "text/html", page).await;
                return Ok(code);
            }
            // The person refused, or the authorization server did.
            Ok(CallbackResult::Error(error)) => {
                answer(&mut sock, "400 Bad Request", "text/plain", error.message()).await;
                return Err(error.message().to_owned());
            }
            Err(_) => {
                let refusal = "Invalid OAuth callback parameters (state or iss mismatch).";
                answer(&mut sock, "400 Bad Request", "text/plain", refusal).await;
            }
        }
    }
}
