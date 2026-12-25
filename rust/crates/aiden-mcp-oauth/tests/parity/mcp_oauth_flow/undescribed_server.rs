//! A sign-in and its renewal with an authorization server that has no metadata document.

use super::{Extra, FlowFailure, Harness, register_guard};
use crate::fake_oauth_server::{CannedResponse, FakeOAuthServerOptions};

/// rust-only: Pi asks an authorization server without a metadata document at `/register`, `/authorize`
/// and `/token` of its origin (`@earendil-works/pi-mcp` `oauth/flow.js`)
#[test]
fn an_authorization_server_without_a_document_is_asked_at_the_default_addresses() {
    let _serial = register_guard();
    let options = FakeOAuthServerOptions { undescribed: true, ..FakeOAuthServerOptions::default() };
    let h = Harness::setup(options, Extra::default());
    h.authorize_default().expect("authorized");
    for path in ["/register", "/authorize", "/token"] {
        assert_eq!(h.fake.seen.requests_to(path).len(), 1, "{path}");
    }
    h.fake.expire_access_tokens();
    assert_eq!(h.background_connect_default().expect("renewed").len(), 1);
    assert_eq!(h.fake.seen.requests_to("/token").len(), 2);
}

/// rust-only: the address was only guessed, so an answer without an OAuth error keeps the sign-in
/// (main ends it: `mcp-oauth-provider-core.ts` `refusedRedirect`)
#[test]
fn a_guessed_address_ends_a_sign_in_only_with_an_oauth_error() {
    let _serial = register_guard();
    let options = FakeOAuthServerOptions { undescribed: true, ..FakeOAuthServerOptions::default() };
    let h = Harness::setup(options, Extra::default());
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    let answers = |status, body: &str| {
        let body = body.to_owned();
        *h.fake.control.refresh_response.lock().unwrap() =
            Some(CannedResponse { status, content_type: "text/html".to_owned(), body });
    };
    for (status, body) in [(404, ""), (403, "<html>"), (200, "<html>"), (429, ""), (404, r#"{"error":"not_found"}"#)] {
        answers(status, body);
        let failure = h.background_connect_default().expect_err("not renewed");
        assert_eq!(failure, FlowFailure::RefreshUnavailable, "{status} {body}");
    }
    *h.fake.control.refresh_response.lock().unwrap() = None;
    assert_eq!(h.background_connect_default().expect("renewed on the next connection").len(), 1);
    h.fake.expire_access_tokens();
    answers(400, r#"{"error":"invalid_grant"}"#);
    assert_eq!(h.background_connect_default().expect_err("ended"), FlowFailure::SignInRequired);
}
