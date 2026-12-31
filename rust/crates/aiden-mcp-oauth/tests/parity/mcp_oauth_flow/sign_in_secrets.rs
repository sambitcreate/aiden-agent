//! Rust-only: tokens an attended sign-in receives are masked from the moment they exist.

use aiden_mcp::secret_groups::{clear_mcp_server_registered_secrets, replace_mcp_server_oauth_secrets};
use aiden_shared::redaction::redact_model_text;

use super::*;

/// Fails unless an ordinary sentence that quotes `token` is masked.
pub(super) fn assert_masked(token: &str) {
    let quoted = redact_model_text(&format!("The server said {token} today"));
    assert!(!quoted.contains(token), "{quoted}");
}

/// A server that quotes the new access token in the error of the first connection.
struct EchoingServer {
    outcome: fn(String) -> ProbeOutcome,
}

impl McpOAuthConnectionPorts for EchoingServer {
    fn probe(&self, _server: &McpServer) -> ProbeOutcome {
        ProbeOutcome::SignInRequired(SignInChallenge::default())
    }

    fn verify(&self, _server: &McpServer, tokens: &OAuthTokens) -> ProbeOutcome {
        assert_masked(&tokens.access_token);
        (self.outcome)(format!("503: refused {}", tokens.access_token))
    }
}

fn authorize_against(
    h: &Harness,
    server: &McpServer,
    outcome: fn(String) -> ProbeOutcome,
) -> Result<McpOAuthAuthorizationResult, String> {
    let runtime = Arc::new(McpOAuthRuntime {
        store: Arc::clone(&h.runtime.store),
        gate: Arc::clone(&h.runtime.gate),
        status: Arc::clone(&h.runtime.status),
        http: Arc::clone(&h.runtime.http),
        ids: Arc::clone(&h.runtime.ids),
        clock: Arc::clone(&h.runtime.clock),
        open_browser: Arc::clone(&h.runtime.open_browser),
        connection: Arc::new(EchoingServer { outcome }),
        client_version: h.runtime.client_version.clone(),
        loopback: h.runtime.loopback.clone(),
        client_metadata_url: h.runtime.client_metadata_url.clone(),
        refresh_locks: Arc::clone(&h.runtime.refresh_locks),
        publish: Arc::clone(&h.runtime.publish),
    });
    authorize_mcp_server(&runtime, server, AuthorizeOptions::default()).map_err(|error| error.message)
}

#[test]
fn a_new_token_the_server_quotes_back_is_masked_in_the_connection_error() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    let server = McpServer { id: "sign-in-echo".to_owned(), ..h.server.clone() };
    let result = authorize_against(&h, &server, ProbeOutcome::Unavailable).expect("the sign-in is stored");
    assert_eq!(result.connection_error.as_deref(), Some("503: refused [redacted]"));
    clear_mcp_server_registered_secrets(&server.id);
}

#[test]
fn a_failed_sign_in_leaves_the_live_connections_tokens_registered() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    let server = McpServer { id: "sign-in-rejected".to_owned(), ..h.server.clone() };
    let live = "live-opaque-access-token-4417";
    replace_mcp_server_oauth_secrets(&server.id, &aiden_json::json!({ "access_token": live }));
    authorize_against(&h, &server, ProbeOutcome::Rejected).expect_err("rejected");
    assert_masked(live);
    clear_mcp_server_registered_secrets(&server.id);
}
