//! port-of: main/services/mcp-oauth-flow.test.ts
//!
//! A sign-in with Microsoft Entra, whose document names the `{tenantid}` template as its issuer.

use std::sync::PoisonError;

use super::{Extra, Harness, register_guard};
use crate::fake_oauth_server::FakeOAuthServerOptions;

fn entra(callback_issuer: &'static str) -> FakeOAuthServerOptions {
    FakeOAuthServerOptions {
        authorization_server_path: "/organizations/v2.0",
        metadata_issuer: Some("/{tenantid}/v2.0"),
        callback_issuer: Some(callback_issuer),
        issuer_parameter_supported: true,
        ..FakeOAuthServerOptions::default()
    }
}

/// ts: Entra multi-tenant {tenantid} issuer template completes interactive sign-in with concrete tenant GUID callback and background refresh
#[test]
fn a_sign_in_with_entra_ends_with_a_tenants_issuer_and_is_renewed_in_the_background() {
    let _serial = register_guard();
    let h = Harness::setup(entra("/11111111-2222-3333-4444-555555555555/v2.0"), Extra::default());
    let result = h.authorize_default().expect("authorized");
    assert!(result.authorized && result.connection_error.is_none(), "{result:?}");
    let asked = || {
        let requests = h.fake.seen.token_requests.lock().unwrap_or_else(PoisonError::into_inner);
        requests.iter().map(|request| (request.grant.clone(), request.status)).collect::<Vec<_>>()
    };
    assert_eq!(asked(), [("authorization_code".to_owned(), 200)]);
    let token = || h.session().tokens.expect("tokens").access_token;
    let first = token();

    // An expired access token: a background connection finds the server again and renews it.
    h.fake.expire_access_tokens();
    let tools = h.background_connect_default().expect("connected");
    assert_eq!(tools[0].get("name").and_then(aiden_json::Value::as_str), Some("echo"));
    assert_ne!(token(), first);
    assert_eq!(asked(), [("authorization_code".to_owned(), 200), ("refresh_token".to_owned(), 200)]);
}
