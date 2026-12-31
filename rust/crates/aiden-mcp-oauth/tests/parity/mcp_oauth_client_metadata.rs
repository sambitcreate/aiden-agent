//! port-of: main/services/mcp-oauth-client-metadata.test.ts

use std::time::Duration;

use aiden_mcp_oauth::client::{
    AIDEN_MCP_CLIENT_METADATA_URL, DEFAULT_MCP_OAUTH_CLIENT_NAME, FailureKind, McpOAuthClientMetadata,
    discover_authorization_server_metadata, explain_mcp_oauth_failure, mcp_api_key_header_value, register_client,
};
use aiden_mcp_oauth::http::HttpResponse;
use aiden_mcp_oauth::urls::mcp_oauth_redirect_uri;

use crate::support::{ClosureHttp, value};

fn timeout() -> Duration {
    Duration::from_secs(5)
}

/// ts: default MCP OAuth metadata is a native PKCE loopback client named Aiden Agent
#[test]
fn default_mcp_oauth_metadata_is_a_native_pkce_loopback_client_named_aiden_agent() {
    let metadata = McpOAuthClientMetadata::new(None, &mcp_oauth_redirect_uri());
    assert_eq!(metadata.client_name, DEFAULT_MCP_OAUTH_CLIENT_NAME);
    assert_eq!(metadata.application_type, "native");
    assert_eq!(metadata.token_endpoint_auth_method, "none");
    assert_eq!(metadata.redirect_uris, [mcp_oauth_redirect_uri()]);
    let redirect = url::Url::parse(&mcp_oauth_redirect_uri()).unwrap();
    assert_eq!(redirect.scheme(), "http");
    assert_eq!(redirect.host_str(), Some("127.0.0.1"));
    assert_eq!(redirect.path(), "/callback");
    assert!(redirect.port().is_some_and(|port| port > 0));
    assert_eq!(McpOAuthClientMetadata::new(Some("  Codex  "), &mcp_oauth_redirect_uri()).client_name, "Codex");
}

/// ts: the checked-in client metadata document describes the client Aiden registers as
#[test]
fn the_checked_in_client_metadata_document_describes_the_client_aiden_registers_as() {
    // The document a hosted CIMD URL must serve (docs/mcp/aiden-agent-client-metadata.json).
    let path = {
        let _spawn = crate::support::sockets_and_spawns();
        aiden_testkit::repo_path("docs/mcp/aiden-agent-client-metadata.json")
    };
    let text = std::fs::read_to_string(path).unwrap();
    let document = aiden_json::parse(&text).unwrap();
    let registered = McpOAuthClientMetadata::new(None, &mcp_oauth_redirect_uri()).to_value();
    for field in ["client_name", "grant_types", "response_types", "token_endpoint_auth_method", "application_type"] {
        assert_eq!(document.get(field), registered.get(field), "{field}");
    }
    assert_eq!(
        document.get("redirect_uris").map(aiden_json::to_string).unwrap(),
        "[\"http://127.0.0.1:41390/callback\",\"http://localhost:41390/callback\"]",
        "either loopback name a sign-in may redirect to"
    );
    let client_id = url::Url::parse(document.get("client_id").and_then(aiden_json::Value::as_str).unwrap()).unwrap();
    assert_eq!(client_id.scheme(), "https", "a client ID metadata document URL must be HTTPS");
    assert_ne!(client_id.path(), "/", "and must have a path");
    if let Some(url) = AIDEN_MCP_CLIENT_METADATA_URL {
        assert_eq!(
            document.get("client_id").and_then(aiden_json::Value::as_str),
            Some(url),
            "the document names the URL it is served from"
        );
    }
}

/// ts: API-key header values accept a Bearer token with or without the prefix
#[test]
fn api_key_header_values_accept_a_bearer_token_with_or_without_the_prefix() {
    assert_eq!(mcp_api_key_header_value(" secret ", None), "secret");
    assert_eq!(mcp_api_key_header_value("ghp_abc", Some("Bearer ")), "Bearer ghp_abc");
    assert_eq!(mcp_api_key_header_value("Bearer ghp_abc", Some("Bearer ")), "Bearer ghp_abc");
}

/// ts: a registration endpoint that answers 403 to dynamic registration gets a readable error
#[test]
fn a_registration_endpoint_that_answers_403_to_dynamic_registration_gets_a_readable_error() {
    let forbidden = ClosureHttp(|_: &aiden_mcp_oauth::http::HttpRequest| Ok(HttpResponse::json(403, "Forbidden")));
    let metadata = McpOAuthClientMetadata::new(None, &mcp_oauth_redirect_uri());
    let raw = register_client(&forbidden, "https://figma.example.test", &metadata, None, timeout()).unwrap_err();
    let explained = explain_mcp_oauth_failure(&raw);
    assert!(
        explained.message.contains("only lets approved apps sign in, and it hasn’t approved Aiden"),
        "{}",
        explained.message
    );
    // The advice must not send people back to the page they are already on.
    assert!(!explained.message.contains("Settings"), "{}", explained.message);
    assert_eq!(explained.cause.as_ref(), Some(&raw));
    let denied = aiden_mcp_oauth::client::McpOAuthFailure::plain("Authorization denied: access_denied");
    let explained_denial = explain_mcp_oauth_failure(&denied);
    assert_eq!(explained_denial.message, "Authorization denied: access_denied");
    assert_eq!(explained_denial.cause, None);
    let not_found_body = format!("<html>{}</html>", "Not found\n".repeat(500));
    let not_found_http =
        ClosureHttp(move |_: &aiden_mcp_oauth::http::HttpRequest| Ok(HttpResponse::json(404, &not_found_body)));
    let not_found =
        register_client(&not_found_http, "https://other.example.test", &metadata, None, timeout()).unwrap_err();
    let other = explain_mcp_oauth_failure(&not_found);
    assert_eq!(
        other.message, "This MCP server rejected OAuth client registration (HTTP 404).",
        "the server's body never reaches Settings"
    );
    assert_eq!(other.cause.as_ref(), Some(&not_found));
    let described_http = ClosureHttp(|_: &aiden_mcp_oauth::http::HttpRequest| {
        Ok(HttpResponse::json(
            400,
            "{\"error\":\"invalid_client_metadata\",\"error_description\":\"redirect_uris\\nmust be https\"}",
        ))
    });
    let described =
        register_client(&described_http, "https://other.example.test", &metadata, None, timeout()).unwrap_err();
    assert_eq!(
        explain_mcp_oauth_failure(&described).message,
        "This MCP server rejected OAuth client registration (HTTP 400): redirect_uris must be https"
    );
    assert_eq!(described.kind(), &FailureKind::Registration { status: 400, body: described_body() });
    let _ = value("{}");
}

fn described_body() -> String {
    "{\"error\":\"invalid_client_metadata\",\"error_description\":\"redirect_uris\\nmust be https\"}".to_owned()
}

/// ts: authorization-server metadata with a mismatched issuer points at the metadata URL override
#[test]
fn authorization_server_metadata_with_a_mismatched_issuer_points_at_the_metadata_url_override() {
    let mismatched = ClosureHttp(|_: &aiden_mcp_oauth::http::HttpRequest| {
        Ok(HttpResponse::json(
            200,
            "{\"issuer\":\"https://login.example.test/other\",\"authorization_endpoint\":\"https://login.example.test/authorize\",\"token_endpoint\":\"https://login.example.test/token\",\"response_types_supported\":[\"code\"]}",
        ))
    });
    let raw = discover_authorization_server_metadata(&mismatched, "https://login.example.test/tenant", timeout())
        .unwrap_err();
    let explained = explain_mcp_oauth_failure(&raw);
    assert!(explained.message.contains("Authorization metadata URL"), "{}", explained.message);
    assert_eq!(explained.cause.as_ref(), Some(&raw));
    assert_eq!(raw.kind(), &FailureKind::IssuerMismatch);
}
