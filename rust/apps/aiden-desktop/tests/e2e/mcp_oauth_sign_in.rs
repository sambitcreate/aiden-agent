//! End-to-end desktop test of browser sign-in for a remote connector (`main/services/mcp-oauth.ts`,
//! `main/handlers/mcp-controls.ts`): Settings → Connectors → Edit → Authorize runs the attended
//! sign-in against a loopback fake OAuth authorization server + protected MCP endpoint (the Rust
//! port of `mcp-oauth-test-server.ts`). The "browser" opens only through the app's opener (the
//! harness records it; the test plays the person's browser), the tokens land encrypted in
//! `mcp-oauth.json`, a background MCP connection sends them as a bearer token, and Sign out /
//! Remove clear the stored sign-in. No real browser, network or keychain.

#[allow(
    dead_code,
    unreachable_pub,
    clippy::let_underscore_must_use,
    reason = "shared verbatim with aiden-mcp-oauth's flow suite; this file uses part of it"
)]
#[path = "../../../../crates/aiden-mcp-oauth/tests/parity/fake_oauth_server.rs"]
pub(crate) mod fake_oauth_server;

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use aiden_core::OpenRequest;
use aiden_e2e::{AppHarness, Options};
use aiden_json::Value;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::provider::McpOAuthLoopbackConfig;
use fake_oauth_server::{FakeOAuthServer, FakeOAuthServerOptions, http_get};

const SERVER_ID: &str = "custom-fake";

fn save_servers(app: &AppHarness, servers: &[McpServer]) {
    let values: Vec<Value> = servers.iter().map(McpServer::to_value).collect();
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", Value::Array(values.clone()));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");
}

/// The configured remote connector that signs in with OAuth.
fn oauth_server(fake: &FakeOAuthServer) -> McpServer {
    McpServer {
        id: SERVER_ID.to_owned(),
        name: "Fake".to_owned(),
        transport: McpTransport::Http,
        url: Some(fake.service_url.clone()),
        oauth: true,
        enabled: true,
        ..McpServer::default()
    }
}

/// The app's own OAuth wiring (store, opener, status, publication fence), rebound to a free
/// loopback port so the test never takes the fixed `127.0.0.1:41390` from a running Aiden.
fn bind_test_loopback(app: &AppHarness) {
    let mcp = Arc::clone(&app.state().services.mcp);
    let installed = mcp.oauth().expect("App::new installs browser sign-in");
    mcp.install_oauth_services((*installed).clone().with_loopback(McpOAuthLoopbackConfig {
        port: 0,
        redirect_uri: "http://127.0.0.1:0/callback".to_owned(),
        timeout: Duration::from_secs(30),
        host: "127.0.0.1".to_owned(),
    }));
}

/// Plays the person's browser for the one tab the app opened through its opener: follows the
/// consent redirect to the loopback callback (which answers once the sign-in settled).
fn browse_opened_tab(app: &mut AppHarness) -> String {
    app.wait_until("the browser opened", |a| !a.opener.requests().is_empty());
    let urls: Vec<String> = app
        .opener
        .requests()
        .into_iter()
        .filter_map(|request| match request {
            OpenRequest::Url(url) => Some(url),
            _ => None,
        })
        .collect();
    assert_eq!(urls.len(), 1, "one explicit sign-in opens one tab: {urls:?}");
    let (_, location, _) = http_get(&urls[0]).expect("consent page");
    let callback = location.expect("the consent redirects to the loopback");
    let (status, _, _) = http_get(&callback).expect("the loopback answers");
    assert_eq!(status, 200, "the loopback accepted the callback");
    urls[0].clone()
}

fn open_connectors(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Mcp);
    app.wait_until("Connectors tab", |a| a.has_state("tab", "Connectors", "selected"));
}

/// Scrolls the control with `key` into view (as a person scrolls the dialog), then clicks `name`.
fn click_in_view(app: &mut AppHarness, key: &str, name: &str) {
    let key = key.to_owned();
    app.h.update(move |_, tx| tx.scroll_into_view(&key));
    app.pump();
    app.h.settle();
    app.click_button(name);
}

fn bearer_requests(fake: &FakeOAuthServer) -> Vec<String> {
    fake.seen
        .requests_to("/mcp")
        .into_iter()
        .filter_map(|request| request.headers.get("authorization").cloned())
        .collect()
}

#[test]
fn settings_authorize_signs_a_remote_connector_in_and_sign_out_clears_it() {
    let fake = FakeOAuthServer::start(FakeOAuthServerOptions::default());
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let server = oauth_server(&fake);
    save_servers(&app, std::slice::from_ref(&server));
    bind_test_loopback(&app);
    let mcp = Arc::clone(&app.state().services.mcp);

    // Before sign-in a background connection never contacts the server or opens a browser.
    assert!(mcp.turn_tools(None, None, false).tools.is_empty());
    assert!(fake.seen.requests_to("/mcp").is_empty(), "no unauthenticated request reached the service");
    assert!(app.opener.requests().is_empty(), "nothing opened the browser before Authorize");

    open_connectors(&mut app);
    crate::open_connector_advanced(&mut app, SERVER_ID);
    app.click_button("Edit Fake");
    app.wait_until("Authorize button", |a| a.button("Authorize").is_some());

    click_in_view(&mut app, "mcp-authorize-btn", "Authorize");
    // The sign-in runs off the UI thread: the dialog keeps answering while the browser is open.
    assert!(app.button("Cancel sign-in").is_some(), "the dialog stays live while the browser is open");
    let browsed = browse_opened_tab(&mut app);
    app.wait_until("signed in", |a| a.has_text("Authorized"));

    // Exactly one browser tab, through the app's opener, at the fake's authorization endpoint
    // with PKCE and the loopback redirect.
    let authorize = url::Url::parse(&browsed).expect("authorization URL");
    assert_eq!(authorize.path(), "/authorize");
    let params: std::collections::HashMap<String, String> = authorize.query_pairs().into_owned().collect();
    assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
    assert!(params.get("redirect_uri").is_some_and(|uri| uri.starts_with("http://127.0.0.1:")));

    // The tokens are stored encrypted for this server's binding, never in plain text.
    let oauth = mcp.oauth().expect("installed");
    let state = oauth.sign_in_state(&server);
    assert!(state.authorized && state.has_session && !state.needs_sign_in, "{state:?}");
    let session = oauth.store().get(SERVER_ID, &|| true).expect("stored session");
    let access_token = session.tokens.expect("tokens").access_token;
    let file = std::fs::read_to_string(app.state().paths.user_data.join("mcp-oauth.json")).expect("mcp-oauth.json");
    assert!(!file.contains(&access_token), "the access token is encrypted at rest");
    let config = std::fs::read_to_string(app.state().paths.user_data.join("config.json")).unwrap_or_default();
    assert!(!config.contains(&access_token), "config.json never holds the token");

    // A background connection (a turn's tools) now authenticates with the stored bearer token.
    let status = mcp.status(SERVER_ID);
    assert!(status.connected, "connected over OAuth: {:?}", status.error);
    assert_eq!(status.tools, vec!["echo".to_owned()]);
    let expected = format!("Bearer {access_token}");
    assert!(bearer_requests(&fake).contains(&expected), "the stored token reached /mcp");
    assert_eq!(app.opener.requests().len(), 1, "connecting never opens the browser again");

    // Sign out clears the stored sign-in; the editor offers Authorize again.
    click_in_view(&mut app, "mcp-sign-out-btn", "Sign out");
    app.wait_until("signed out", |a| a.button("Authorize").is_some() && !a.has_text("Authorized"));
    let state = oauth.sign_in_state(&server);
    assert!(!state.authorized && !state.has_session, "{state:?}");
    let before = fake.seen.requests_to("/mcp").len();
    mcp.disconnect(SERVER_ID);
    assert!(mcp.turn_tools(None, None, false).tools.is_empty(), "no tools without a sign-in");
    assert_eq!(fake.seen.requests_to("/mcp").len(), before, "a signed-out server is not contacted");
}

/// Main #1268: Settings signs in to a connector of Microsoft Entra, whose document names every tenant
/// at once, and a turn renews that sign-in.
#[test]
fn settings_authorize_signs_in_with_entra_and_a_connection_renews_it() {
    let fake = FakeOAuthServer::start(FakeOAuthServerOptions {
        authorization_server_path: "/organizations/v2.0",
        metadata_issuer: Some("/{tenantid}/v2.0"),
        callback_issuer: Some("/11111111-2222-3333-4444-555555555555/v2.0"),
        issuer_parameter_supported: true,
        ..FakeOAuthServerOptions::default()
    });
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let server = sign_in(&mut app, &fake);
    let mcp = Arc::clone(&app.state().services.mcp);
    let token = || {
        let session = mcp.oauth().expect("installed").store().get(&server.id, &|| true).expect("stored session");
        session.tokens.expect("tokens").access_token
    };
    let first = token();
    fake.expire_access_tokens();
    mcp.disconnect(&server.id);
    assert_eq!(mcp.turn_tools(None, None, false).tools.len(), 1, "{:?}", mcp.status(&server.id).error);
    assert_ne!(token(), first, "the sign-in was renewed");
}

#[test]
fn cancel_sign_in_stops_the_waiting_browser_sign_in_and_stores_nothing() {
    let fake = FakeOAuthServer::start(FakeOAuthServerOptions::default());
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let server = oauth_server(&fake);
    save_servers(&app, std::slice::from_ref(&server));
    bind_test_loopback(&app);

    open_connectors(&mut app);
    crate::open_connector_advanced(&mut app, SERVER_ID);
    app.click_button("Edit Fake");
    app.wait_until("Authorize button", |a| a.button("Authorize").is_some());
    click_in_view(&mut app, "mcp-authorize-btn", "Authorize");
    // The browser opened (recorded) but the person never finishes; the UI stays live.
    app.wait_until("browser opened", |a| !a.opener.requests().is_empty());
    app.wait_until("Cancel sign-in", |a| a.button("Cancel sign-in").is_some());
    click_in_view(&mut app, "mcp-cancel-sign-in", "Cancel sign-in");
    app.wait_until("sign-in settled", |a| a.button("Authorize").is_some());

    let oauth = app.state().services.mcp.oauth().expect("installed");
    assert!(!oauth.sign_in_state(&server).authorized);
    assert!(fake.seen.token_requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty());
}

#[test]
fn removing_a_signed_in_connector_clears_its_stored_sign_in() {
    let fake = FakeOAuthServer::start(FakeOAuthServerOptions::default());
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let server = oauth_server(&fake);
    save_servers(&app, std::slice::from_ref(&server));
    bind_test_loopback(&app);

    open_connectors(&mut app);
    crate::open_connector_advanced(&mut app, SERVER_ID);
    app.click_button("Edit Fake");
    app.wait_until("Authorize button", |a| a.button("Authorize").is_some());
    click_in_view(&mut app, "mcp-authorize-btn", "Authorize");
    browse_opened_tab(&mut app);
    app.wait_until("signed in", |a| a.has_text("Authorized"));
    let oauth = app.state().services.mcp.oauth().expect("installed");
    assert!(oauth.sign_in_state(&server).has_session);

    // `mcp:remove` → credential cleanup: the removed server's sign-in leaves secure storage.
    app.click_button("Cancel");
    app.wait_until("editor closed", |a| a.button("Remove Fake").is_some());
    app.click_button("Remove Fake");
    app.wait_until("remove dialog", |a| a.button("Remove").is_some());
    app.click_button("Remove");
    app.wait_until("connector removed", |a| a.button("Remove Fake").is_none());
    assert!(app.state().services.mcp.configured_servers().is_empty());
    assert!(!oauth.sign_in_state(&server).has_session, "the stored sign-in was removed with the server");
}

/// Signs the connector `Fake` in as the person does, in Settings.
pub(crate) fn sign_in(app: &mut AppHarness, fake: &FakeOAuthServer) -> McpServer {
    let server = oauth_server(fake);
    save_servers(app, std::slice::from_ref(&server));
    bind_test_loopback(app);
    open_connectors(app);
    crate::open_connector_advanced(app, SERVER_ID);
    app.click_button("Edit Fake");
    app.wait_until("Authorize button", |a| a.button("Authorize").is_some());
    click_in_view(app, "mcp-authorize-btn", "Authorize");
    browse_opened_tab(app);
    app.wait_until("signed in", |a| a.has_text("Authorized"));
    server
}

/// The next token refresh: the authorization server took the old refresh token and holds its answer back.
pub(crate) struct HeldRefresh {
    new_tokens: Receiver<fake_oauth_server::FakeTokens>,
    pub(crate) answer: Sender<()>,
}

impl HeldRefresh {
    /// Ends the access token, so that the next connection has to renew it.
    pub(crate) fn next(fake: &FakeOAuthServer) -> Self {
        let (renewed, new_tokens) = channel();
        let (answer, answered) = channel();
        let mut answered = Some(answered);
        *fake.control.before_refresh_response.lock().expect("the fake server") = Some(Box::new(move |tokens| {
            renewed.send(tokens.clone()).ok();
            answered.take()
        }));
        fake.expire_access_tokens();
        Self { new_tokens, answer }
    }

    /// Waits for the request, and gives the refresh token of the answer.
    pub(crate) fn new_token(&self) -> Option<String> {
        self.new_tokens.recv_timeout(Duration::from_secs(20)).expect("the refresh").refresh_token
    }
}

/// The refresh token the app has saved for the connector.
pub(crate) fn saved_refresh_token(app: &AppHarness) -> Option<String> {
    let oauth = app.state().services.mcp.oauth().expect("installed");
    oauth.store().get(SERVER_ID, &|| true).expect("stored session").tokens.and_then(|tokens| tokens.refresh_token)
}

/// rust-only: a quit in the middle of a token refresh waits for the tokens, because the authorization server
/// took the old refresh token already. After the next launch the connector is still signed in
#[test]
fn a_quit_while_a_sign_in_is_renewed_keeps_the_new_one() {
    let fake = FakeOAuthServer::start(FakeOAuthServerOptions::default());
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let server = sign_in(&mut app, &fake);
    let held = HeldRefresh::next(&fake);
    app.state().services.mcp.disconnect(SERVER_ID);
    app.state().services.mcp.prewarm(Some(SERVER_ID));
    let new_token = held.new_token();

    // The answer comes when the quit is under way.
    let (quitting, quit) = channel::<()>();
    let answering = std::thread::spawn(move || {
        let gone = quit.recv_timeout(Duration::from_millis(700)).is_ok();
        held.answer.send(()).ok();
        gone
    });
    let app = app.relaunch_with(|_| {
        quitting.send(()).ok();
    });
    assert!(!answering.join().expect("the answer"), "the app quit without the new sign-in");
    assert_eq!(saved_refresh_token(&app), new_token);
    assert!(app.state().services.mcp.oauth().expect("installed").sign_in_state(&server).authorized);
}
