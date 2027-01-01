//! What a server's 401 says about the sign-in: where its metadata is and which scope it wants
//! (`adaptRemoteOAuthProvider` in `mcp-remote-transport.ts`, over Pi's `runFlow`).

use std::collections::BTreeMap;

use aiden_mcp_oauth::provider::{McpOAuthConnectionPorts, ProbeOutcome};
use aiden_mcp_oauth::session::McpOAuthSession;

use super::{Extra, Harness, register_guard};
use crate::fake_oauth_server::FakeOAuthServerOptions;

const NAMED: &str = "/meta/prm";
const WELL_KNOWN: &str = "/.well-known/oauth-protected-resource";

/// The query of the page the browser was sent to.
fn opened(h: &Harness) -> BTreeMap<String, String> {
    h.opened.lock().unwrap().last().expect("a page was opened").query_pairs().into_owned().collect()
}

/// rust-only: main passes `challenge.resourceMetadataUrl` to the sign-in and to each renewal
/// (`mcp-remote-transport.ts` `runUnauthorizedFallback`, `onUnauthorized`)
#[test]
fn a_sign_in_and_its_renewals_read_the_metadata_where_the_401_says() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            named_metadata_path: Some(NAMED),
            scopes_supported: Some(vec!["files.read".to_owned(), "files.write".to_owned()]),
            omit_token_scope: true,
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    let page = opened(&h);
    assert_eq!(page.get("scope").map(String::as_str), Some("files.read files.write"));
    assert_eq!(page.get("resource"), Some(&h.fake.service_url));
    assert_eq!(h.session().granted_scope.as_deref(), Some("files.read files.write"));
    let registered = h.fake.seen.registrations.lock().unwrap()[0].clone();
    assert_eq!(registered.get("scope").and_then(aiden_json::Value::as_str), Some("files.read files.write"));
    assert_eq!(h.fake.seen.requests_to(NAMED).len(), 1);

    h.fake.expire_access_tokens();
    assert_eq!(h.background_connect_default().expect("renewed").len(), 1);
    assert_eq!(h.fake.seen.requests_to(NAMED).len(), 2);
    assert_eq!(h.fake.seen.requests_under(WELL_KNOWN).len(), 0, "the 401 named the place");
    let resources: Vec<_> =
        h.fake.seen.token_requests.lock().unwrap().iter().map(|request| request.resource.clone()).collect();
    assert_eq!(resources, vec![Some(h.fake.service_url.clone()); 2]);
}

/// rust-only: a renewal before the token ends has no 401 to read, so it only guesses. The next 401
/// corrects that; main keeps the guess for as long as the connection lives
#[test]
fn a_401_corrects_what_an_early_renewal_guessed() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions { named_metadata_path: Some(NAMED), ..FakeOAuthServerOptions::default() },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    let provider = h.provider(&h.server);
    let guessed = provider.discovery_state().expect("discovery").expect("a server");
    assert_eq!(guessed.resource_metadata, None);
    let token = h.session().tokens.expect("tokens").access_token;
    let named = format!("{}{NAMED}", h.fake.base);
    provider.refresh_stale(Some(&token), Some(&named)).expect("renewed");
    let found = provider.discovery_state().expect("discovery").expect("a server");
    assert_eq!(found.resource_metadata.expect("the named document").resource, h.fake.service_url);
    assert_eq!(h.fake.seen.requests_to(NAMED).len(), 2);
    assert_ne!(h.session().tokens.expect("tokens").access_token, token);
}

/// rust-only: Pi asks for `options.scope || scopes_supported` (`oauth/flow.js` `runFlow`), and main adds
/// what was granted before
#[test]
fn the_scope_a_401_names_goes_before_the_scopes_the_metadata_lists() {
    let _serial = register_guard();
    let listed = || Some(vec!["files.read".to_owned()]);
    for (challenge_scope, scopes_supported, granted, asked) in [
        (Some("api://x/.default"), None, None, Some("api://x/.default")),
        (Some("api://x/.default"), listed(), None, Some("api://x/.default")),
        (Some("api://x/.default"), listed(), Some("files.write"), Some("files.write api://x/.default")),
        (Some("offline_access"), None, None, Some("offline_access")),
        (Some(""), listed(), None, Some("files.read")),
        (None, Some(Vec::new()), None, None),
    ] {
        let h = Harness::setup(
            FakeOAuthServerOptions { challenge_scope, scopes_supported, ..FakeOAuthServerOptions::default() },
            Extra::default(),
        );
        let binding = h.binding(&h.server);
        h.seed(&McpOAuthSession {
            authorization_binding: Some(binding),
            granted_scope: granted.map(str::to_owned),
            grant_id: Some("earlier".to_owned()),
            ..McpOAuthSession::default()
        });
        h.authorize_default().expect("authorized");
        let page = opened(&h);
        assert_eq!(page.get("scope").map(String::as_str), asked, "{challenge_scope:?}");
        let consent = asked == Some("offline_access");
        assert_eq!(page.get("prompt").map(String::as_str), consent.then_some("consent"), "{challenge_scope:?}");
    }
}

/// rust-only: a cross-origin redirect is a discovery miss, and Pi's `selectResource` names no resource
/// without a document
#[test]
fn a_sign_in_without_metadata_names_no_resource() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            metadata_redirect: Some(crate::fake_oauth_server::MetadataRedirect::CrossOrigin),
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    assert_eq!(opened(&h).get("resource"), None);
    assert_eq!(h.fake.seen.token_requests.lock().unwrap()[0].resource, None);
}

/// rust-only: a remote server's 401 may not send Aiden to this device
/// (`validateChallengeResourceMetadata`)
#[test]
fn the_probe_refuses_an_unsafe_metadata_address_and_reads_a_safe_one() {
    use aiden_mcp_oauth::hook::SignInChallenge;
    let remote = "https://mcp.example.test/mcp";
    let read = |header: &str| SignInChallenge::from_header(Some(header), remote);
    for unsafe_address in
        ["http://127.0.0.1:9/prm", "http://login.example.test/prm", "https://a:b@login.example.test/prm"]
    {
        let error = read(&format!("Bearer resource_metadata=\"{unsafe_address}\"")).expect_err(unsafe_address);
        assert_eq!(error.class_name(), "OAuthInsecureEndpointError");
    }
    let named = read("Bearer resource_metadata=\"https://login.example.test/prm\", scope=\"a b\"").expect("safe");
    assert_eq!(named.resource_metadata_url.as_deref(), Some("https://login.example.test/prm"));
    assert_eq!(named.scope.as_deref(), Some("a b"));
    assert_eq!(read("Bearer resource_metadata=\"\", scope=\"\"").expect("empty"), SignInChallenge::default());

    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            named_metadata_path: Some(NAMED),
            challenge_scope: Some("files.read"),
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    let probed = aiden_mcp_oauth::hook::McpHttpConnectionPorts::new().probe(&h.server);
    let expected = SignInChallenge {
        resource_metadata_url: Some(format!("{}{NAMED}", h.fake.base)),
        scope: Some("files.read".to_owned()),
    };
    assert_eq!(probed, ProbeOutcome::SignInRequired(expected));
}
