//! The sign-ins of `aiden mcp login` in a turn's connections (`createCliMcpPool` in
//! `packages/cli/src/mcp.ts`), over the same stored session a Bot's connections use.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::mcp::CliMcpSignIns;
use aiden_mcp::http_transport::{AuthChallenge, HttpAuthProvider};
use aiden_mcp::rpc::McpError;
use aiden_mcp::secret_groups::replace_mcp_server_oauth_secrets;
use aiden_mcp::server::McpServer;
use aiden_mcp_oauth::provider::McpOAuthRefreshUnavailableError;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens, mcp_token_refresh_due_at};
use serde_json::Value;

use super::super::{aj_to_sj, now_ms};
use super::resolve_client_secret;
use super::sign_in::{SIGN_IN_FIRST, current_sign_in, incarnation, refresh_sign_in};

/// The sign-ins of one agent directory.
struct StoredSignIns(PathBuf);

/// The sign-ins the turns of `agent_dir` connect with.
pub fn mcp_turn_sign_ins(agent_dir: &Path) -> Arc<dyn CliMcpSignIns> {
    Arc::new(StoredSignIns(agent_dir.to_path_buf()))
}

#[async_trait::async_trait]
impl CliMcpSignIns for StoredSignIns {
    async fn incarnation(&self, server: &McpServer) -> Result<String, String> {
        let server = aj_to_sj(&server.to_value());
        // Refused before anything is sent when the list holds the secret itself.
        let _ = resolve_client_secret(&self.0, &server).await?;
        current_sign_in(&self.0, &server).await.map(|(session, _)| incarnation(&session))
    }

    fn auth(&self, server: &McpServer) -> Arc<dyn HttpAuthProvider> {
        Arc::new(StoredSignIn {
            agent_dir: self.0.clone(),
            id: server.id.clone(),
            server: aj_to_sj(&server.to_value()),
            keep: Mutex::new(None),
        })
    }
}

/// What one connection sends.
struct StoredSignIn {
    agent_dir: PathBuf,
    id: String,
    server: Value,
    /// The token that could not be renewed early. It is sent until the server refuses it.
    keep: Mutex<Option<String>>,
}

/// Runs `work` from one of the transport's blocking threads.
fn wait<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    let runtime = tokio::runtime::Handle::try_current().map_err(|error| error.to_string())?;
    runtime.block_on(work)
}

/// Why nothing can be sent: a person signs in, or the renewal is tried again later.
fn failed(error: String, status: Option<u16>) -> McpError {
    if error.starts_with(SIGN_IN_FIRST) {
        return McpError::auth_required(status).with_message(error);
    }
    let busy = error.starts_with("Another Aiden process owns");
    let cause = if busy { "another Aiden process is renewing this sign-in" } else { error.as_str() };
    McpError::io(McpOAuthRefreshUnavailableError::new(cause).to_string())
        .with_class("McpOAuthRefreshUnavailableError")
        .with_status(status.unwrap_or(503))
}

/// Whether the authorization server gave an address no credential may go to
/// (`isFatalOAuthEndpointError`).
fn names_an_unsafe_address(error: &str) -> bool {
    error.starts_with("OAuth endpoint URL") || error.starts_with("OAuth metadata URL")
}

impl StoredSignIn {
    fn current(&self) -> Result<(McpOAuthSession, OAuthTokens), McpError> {
        let current = wait(current_sign_in(&self.agent_dir, &self.server)).map_err(|error| failed(error, None))?;
        // Nothing a server answers may show them.
        replace_mcp_server_oauth_secrets(&self.id, &current.1.to_value());
        Ok(current)
    }

    fn renew(&self, refused: &str, challenge: Option<&str>) -> Result<(), String> {
        wait(refresh_sign_in(&self.agent_dir, &self.server, refused, challenge))
    }

    fn keep(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.keep.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl HttpAuthProvider for StoredSignIn {
    fn token(&self) -> Result<Option<String>, McpError> {
        let (session, tokens) = self.current()?;
        let due = mcp_token_refresh_due_at(&session).is_some_and(|due| now_ms() as f64 >= due);
        if !due || self.keep().as_deref() == Some(&tokens.access_token) {
            return Ok(Some(tokens.access_token));
        }
        match self.renew(&tokens.access_token, None) {
            Ok(()) => self.current().map(|(_, tokens)| Some(tokens.access_token)),
            Err(error) if error.starts_with(SIGN_IN_FIRST) || names_an_unsafe_address(&error) => {
                Err(failed(error, None))
            }
            // It may still hold for a moment: the server decides.
            Err(_) => {
                *self.keep() = Some(tokens.access_token.clone());
                Ok(Some(tokens.access_token))
            }
        }
    }

    fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError> {
        let status = Some(challenge.status);
        // More permission than the person gave needs the person; the sign-in itself is good.
        let refused = challenge.token.as_deref().filter(|_| challenge.status != 403);
        let Some(refused) = refused else { return Err(failed(format!("{SIGN_IN_FIRST} {}.", self.id), status)) };
        *self.keep() = None;
        self.renew(refused, challenge.www_authenticate.as_deref()).map_err(|error| failed(error, status))
    }
}
