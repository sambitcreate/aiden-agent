//! The sign-in part of a kept tool catalog's fingerprint.

use aiden_mcp_oauth::session::mcp_tool_catalog_oauth_marker;

use super::*;

/// Main #1155: a kept tool catalog follows the grant, not the access token.
#[test]
fn a_tool_catalog_marker_survives_a_refresh_and_ends_with_the_grant() {
    let session = |grant_id: &str, access: &str| McpOAuthSession {
        authorization_binding: Some(binding()),
        grant_id: Some(grant_id.to_owned()),
        tokens: Some(OAuthTokens { refresh_token: Some(format!("refresh-{access}")), ..tokens(access) }),
        ..McpOAuthSession::default()
    };
    let marker = mcp_tool_catalog_oauth_marker(&session("grant-1", "access-1")).unwrap();
    assert!(!marker.contains("access-1"), "no token: {marker}");
    assert_eq!(mcp_tool_catalog_oauth_marker(&session("grant-1", "access-2")), Some(marker.clone()));
    assert_ne!(mcp_tool_catalog_oauth_marker(&session("grant-2", "access-1")), Some(marker));
    let signed_out = McpOAuthSession { tokens: None, ..session("grant-1", "access-1") };
    assert_eq!(mcp_tool_catalog_oauth_marker(&signed_out), None);
    assert_eq!(mcp_tool_catalog_oauth_marker(&McpOAuthSession::default()), None);
}
