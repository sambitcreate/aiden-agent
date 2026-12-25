//! A sign-in and its renewal with an authorization server that has no metadata document.

use super::{Extra, Harness, register_guard};
use crate::fake_oauth_server::FakeOAuthServerOptions;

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
