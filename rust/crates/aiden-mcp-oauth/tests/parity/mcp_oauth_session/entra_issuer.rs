//! port-of: main/services/mcp-oauth-session.test.ts
//!
//! The `{tenantid}` issuer of Microsoft Entra: what it stands for, and everything it does not.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{RandomIds, SystemClock};
use aiden_json::json;
use aiden_mcp::http_transport::{AuthChallenge, HttpAuthProvider};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::client::FailureKind;
use aiden_mcp_oauth::hook::McpOAuthAuthProvider;
use aiden_mcp_oauth::http::HttpRequest;
use aiden_mcp_oauth::issuer::{accepts_mcp_oauth_callback_issuers, matches_mcp_oauth_tenant_template};
use aiden_mcp_oauth::operation::McpOAuthOperationGate;
use aiden_mcp_oauth::provider::{
    AuthFailureReason, AuthorizeOptions, McpOAuthLoopbackConfig, McpOAuthRuntime, McpOAuthStatusSink,
    NoConnectionPorts, RefreshLocks, authorize_mcp_server, background_provider,
};
use aiden_mcp_oauth::session::{clear_mcp_step_up_scope, record_mcp_step_up_scope};
use aiden_mcp_oauth::store::McpOAuthSessionStore as _;

use super::*;
use crate::support::MemoryStore;

const ENTRA: &str = "https://login.microsoftonline.com";
const TEMPLATE: &str = "https://login.microsoftonline.com/{tenantid}/v2.0";
const TENANT: &str = "https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/v2.0";
const SERVICE: &str = "https://mcp.fabric.test/mcp";

/// ts: matchesMcpOAuthTenantTemplate accepts Entra multi-tenant templates directionally and rejects unsafe mismatches
#[test]
fn a_tenant_template_matches_its_tenants_in_one_direction_and_nothing_else() {
    let matches = |template: &str, concrete: &str| matches_mcp_oauth_tenant_template(Some(template), Some(concrete));
    let encoded = format!("{ENTRA}/%7Btenantid%7D/v2.0");
    let organizations = format!("{ENTRA}/organizations/v2.0");
    for concrete in [&organizations, &format!("{ENTRA}/common/v2.0"), &format!("{ENTRA}/consumers/v2.0"), TENANT] {
        assert!(matches(TEMPLATE, concrete), "{concrete}");
        assert!(matches(&encoded, concrete), "{concrete}");
        assert!(!matches(concrete, TEMPLATE), "the reversed direction is refused: {concrete}");
    }
    assert!(matches(&format!("{TEMPLATE}/"), &format!("{organizations}/")), "the same trailing slash");
    for (concrete, what) in [
        ("https://evil.microsoftonline.com/organizations/v2.0", "another origin"),
        ("https://login.microsoftonline.com:8443/organizations/v2.0", "another port"),
        ("http://login.microsoftonline.com/organizations/v2.0", "another scheme"),
        ("https://user@login.microsoftonline.com/organizations/v2.0", "a user name"),
        ("https://user:secret@login.microsoftonline.com/organizations/v2.0", "credentials"),
        ("https://login.microsoftonline.com/organizations/v1.0", "another suffix"),
        ("https://login.microsoftonline.com/organizations/v2.0/extra", "an extra segment"),
        ("https://login.microsoftonline.com/organizations/v2.0/", "a trailing slash"),
        ("https://login.microsoftonline.com/organizations/v2.0?x=1", "a query"),
        ("https://login.microsoftonline.com/organizations/v2.0#frag", "a fragment"),
        ("https://login.microsoftonline.com/organizations/v2.0?", "an empty query"),
        ("https://login.microsoftonline.com/organizations/v2.0#", "an empty fragment"),
        ("https://login.microsoftonline.com/%2e%2e/v2.0", "encoded dots"),
        ("https://login.microsoftonline.com/a%2fb/v2.0", "an encoded slash"),
        ("https://login.microsoftonline.com/a%5cb/v2.0", "an encoded backslash"),
        ("https://login.microsoftonline.com/%252e%252e/v2.0", "dots encoded twice"),
        ("https://login.microsoftonline.com/a%zz/v2.0", "a broken escape"),
        ("https://login.microsoftonline.com/%ff/v2.0", "an escape that is no text"),
        ("https://login.microsoftonline.com//v2.0", "an empty tenant"),
        ("https://login.microsoftonline.com/", "no path"),
        ("https://login.microsoftonline.com", "no path and no slash"),
        ("not an address", "no address"),
        (TEMPLATE, "the placeholder itself"),
        (&encoded, "the encoded placeholder"),
    ] {
        assert!(!matches(TEMPLATE, concrete), "{what}");
    }
    assert!(!matches(&format!("{TEMPLATE}/"), &organizations), "the template's trailing slash");
    assert!(!matches(&format!("{TEMPLATE}?"), &organizations), "the template's empty query");
    assert!(!matches(&format!("{ENTRA}/{{other}}/v2.0"), &organizations), "another placeholder");
    assert!(!matches(&format!("{ENTRA}/v2.0/{{tenantid}}"), &format!("{ENTRA}/v2.0/organizations")), "another place");
    assert!(!matches_mcp_oauth_tenant_template(None, Some(&organizations)));
    assert!(!matches_mcp_oauth_tenant_template(Some(TEMPLATE), None));
}

fn entra_metadata(issuer: &str, authority: &str) -> Value {
    let base = authority.trim_end_matches("/v2.0");
    json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{base}/oauth2/v2.0/authorize"),
        "token_endpoint": format!("{base}/oauth2/v2.0/token"),
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
        "authorization_response_iss_parameter_supported": true,
    })
}

/// A sign-in that waits for its callback from `authority`, which names `issuer` as its own.
fn waiting_flow(issuer: &str, authority: &str) -> McpOAuthAuthorizationFlow {
    let mut flow = McpOAuthAuthorizationFlow::new(Some(SERVICE), &RandomIds);
    let discovery = json!({
        "authorizationServerUrl": authority,
        "authorizationServerMetadata": entra_metadata(issuer, authority),
    });
    flow.save_discovery(&DiscoveryState::from_value(&discovery).unwrap()).unwrap();
    let base = authority.trim_end_matches("/v2.0");
    let url = format!("{base}/oauth2/v2.0/authorize?response_type=code&state={}", flow.state);
    flow.authorization_url(&url::Url::parse(&url).unwrap(), None).unwrap();
    flow
}

/// ts: McpOAuthAuthorizationFlow accepts Entra {tenantid} discovery and concrete tenant GUID callback issuers
#[test]
fn a_sign_in_accepts_the_template_from_discovery_and_a_tenant_from_the_callback() {
    let answer = |flow: &McpOAuthAuthorizationFlow, code: &str, issuers: &[&str]| {
        let mut callback = callback_url(&format!("state={}&code={code}", flow.state));
        for issuer in issuers {
            callback.query_pairs_mut().append_pair("iss", issuer);
        }
        callback
    };
    for tenant in ["organizations", "common", "consumers"] {
        let mut flow = waiting_flow(TEMPLATE, &format!("{ENTRA}/{tenant}/v2.0"));
        let refused: [&[&str]; 6] = [
            &["https://evil.example.test/11111111-2222-3333-4444-555555555555/v2.0"],
            &["https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/v1.0"],
            &["https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/v2.0/"],
            &["https://login.microsoftonline.com/%7Btenantid%7D/v2.0"],
            &[TENANT, TENANT],
            &[],
        ];
        for issuers in refused {
            let error = flow.callback(&answer(&flow, "c", issuers)).unwrap_err();
            assert!(error.contains("issuer"), "{issuers:?}: {error}");
        }
        let callback = answer(&flow, "entra-code", &[TENANT]);
        assert_eq!(flow.callback(&callback), Ok(CallbackResult::Code("entra-code".to_owned())));
        let exchange = flow.code_exchange("entra-code");
        assert_eq!(exchange.authorization_code, "entra-code");
        assert_eq!(exchange.iss.as_deref(), Some(TEMPLATE));
    }

    // A server that names one tenant is not answered for by the placeholder.
    let mut concrete = waiting_flow(TENANT, TENANT);
    let spoofed = answer(&concrete, "spoofed", &[TEMPLATE]);
    assert!(concrete.callback(&spoofed).unwrap_err().contains("issuer"));

    // Discovery is held to the same direction and origin.
    for (issuer, authority) in [
        (TENANT, TEMPLATE),
        ("https://evil.example.test/{tenantid}/v2.0", TENANT),
        ("https://login.microsoftonline.com/{tenantid}/v1.0", TENANT),
    ] {
        let state = json!({
            "authorizationServerUrl": authority,
            "authorizationServerMetadata": entra_metadata(issuer, authority),
        });
        let error = McpOAuthAuthorizationFlow::new(Some(SERVICE), &RandomIds)
            .save_discovery(&DiscoveryState::from_value(&state).unwrap())
            .unwrap_err();
        assert!(error.contains("issuer"), "{issuer} for {authority}: {error}");
    }
    let sent = [TENANT.to_owned()];
    assert!(accepts_mcp_oauth_callback_issuers(&sent, Some(TEMPLATE), true));
    assert!(!accepts_mcp_oauth_callback_issuers(&sent, None, false), "an issuer nobody expects");
    assert!(accepts_mcp_oauth_callback_issuers(&[], Some(TEMPLATE), false));
}

struct NoStatus;

impl McpOAuthStatusSink for NoStatus {
    fn clear_auth_failure(&self, _server_id: &str) {}
    fn auth_failure(&self, _server_id: &str, _reason: AuthFailureReason) {}
    fn background_sign_in_required(&self, _server_id: &str, _had_stored_sign_in: bool) {}
}

/// Entra as a connector's authorization server: `renewed` is what a refresh answers with.
fn entra(request: &HttpRequest, renewed: Option<&str>) -> HttpResponse {
    let authority = format!("{ENTRA}/organizations/v2.0");
    let path = url::Url::parse(&request.url).unwrap().path().to_owned();
    let answer = |value: &Value| HttpResponse::json(200, &aiden_json::to_string(value));
    if path.contains("oauth-protected-resource") {
        return answer(&json!({ "resource": SERVICE, "authorization_servers": [authority] }));
    }
    if path.contains("oauth-authorization-server") {
        return answer(&entra_metadata(TEMPLATE, &authority));
    }
    match renewed {
        Some(access) if path.ends_with("/token") => answer(&json!({
            "access_token": access, "refresh_token": "rotated-refresh", "token_type": "Bearer", "expires_in": 3600,
        })),
        _ => HttpResponse::json(404, "{}"),
    }
}

/// The connector, a stored sign-in with `scope`, and every page its sign-ins open.
fn connector(
    renewed: Option<&'static str>,
) -> (Arc<McpOAuthRuntime>, McpServer, Arc<MemoryStore>, Arc<Mutex<Vec<url::Url>>>) {
    let mut server = McpServer {
        id: "fabric".to_owned(),
        name: "Fabric".to_owned(),
        transport: McpTransport::Http,
        url: Some(SERVICE.to_owned()),
        oauth: true,
        enabled: true,
        ..McpServer::default()
    };
    server.oauth_client_id = Some("entra-client".to_owned());
    let binding = aiden_mcp_oauth::identity::mcp_oauth_binding_for_server(&server).unwrap();
    let session = McpOAuthSession {
        authorization_binding: Some(binding),
        grant_id: Some("grant".to_owned()),
        tokens: Some(OAuthTokens {
            refresh_token: Some("initial-refresh".to_owned()),
            scope: Some("Dataset.Read.All".to_owned()),
            ..tokens("expired-token")
        }),
        ..McpOAuthSession::default()
    };
    let store = Arc::new(MemoryStore::with_sessions(&[(&server.id, session)]));
    let opened = Arc::new(Mutex::new(Vec::new()));
    let pages = Arc::clone(&opened);
    let runtime = Arc::new(McpOAuthRuntime {
        store: store.clone(),
        gate: Arc::new(McpOAuthOperationGate::new()),
        status: Arc::new(NoStatus),
        http: Arc::new(ClosureHttp(move |request: &HttpRequest| Ok(entra(request, renewed)))),
        ids: Arc::new(RandomIds),
        clock: Arc::new(SystemClock::new()),
        open_browser: Arc::new(move |url: &str| {
            pages.lock().unwrap().push(url::Url::parse(url).unwrap());
            Err("The test has no browser.".to_owned())
        }),
        connection: Arc::new(NoConnectionPorts),
        client_version: "test".to_owned(),
        loopback: McpOAuthLoopbackConfig {
            port: 0,
            redirect_uri: "http://127.0.0.1:0/callback".to_owned(),
            timeout: Duration::from_secs(5),
            host: "127.0.0.1".to_owned(),
        },
        client_metadata_url: None,
        refresh_locks: Arc::new(RefreshLocks::default()),
        publish: Arc::new(|_server_id, operation| operation()),
    });
    (runtime, server, store, opened)
}

/// ts: remote MCP transport retries Entra {tenantid} discovery across interactive, refresh, and insufficient_scope flows while keeping strict mismatches failing
#[test]
fn a_sign_in_a_refresh_and_a_step_up_find_entra_and_another_issuer_stays_refused() {
    let _sockets = crate::support::sockets_and_spawns();
    clear_mcp_step_up_scope(Some(SERVICE));
    let scopes = |url: &url::Url| url.query_pairs().find(|(name, _)| name == "scope").map(|(_, it)| it.into_owned());

    // 1. A sign-in gets as far as Entra's own page.
    let (runtime, server, _, opened) = connector(None);
    let _no_browser = authorize_mcp_server(&runtime, &server, AuthorizeOptions::default()).unwrap_err();
    let pages = opened.lock().unwrap().clone();
    assert_eq!(pages.len(), 1);
    assert!(pages[0].as_str().starts_with(&format!("{ENTRA}/organizations/oauth2/v2.0/authorize?")), "{}", pages[0]);
    assert_eq!(scopes(&pages[0]).as_deref(), Some("Dataset.Read.All"));

    // 2. A background connection renews the token.
    let (runtime, server, store, opened) = connector(Some("fresh-entra-token"));
    let provider = Arc::new(background_provider(Arc::clone(&runtime), &server, None).unwrap());
    let refused = |status, header: Option<&str>| AuthChallenge {
        status,
        www_authenticate: header.map(str::to_owned),
        service_url: SERVICE.to_owned(),
        token: Some("expired-token".to_owned()),
    };
    McpOAuthAuthProvider::new(provider).on_unauthorized(&refused(401, None)).unwrap();
    let saved = store.get(&server.id, &|| true).unwrap().tokens.unwrap();
    assert_eq!(saved.access_token, "fresh-entra-token");
    assert_eq!(saved.refresh_token.as_deref(), Some("rotated-refresh"));
    assert!(opened.lock().unwrap().is_empty(), "a refresh opens no page");

    // 3. A refused scope asks for a sign-in, and that sign-in asks for both scopes.
    let (runtime, server, _, opened) = connector(None);
    let provider = Arc::new(background_provider(Arc::clone(&runtime), &server, None).unwrap());
    let challenge = r#"Bearer error="insufficient_scope", scope="Dataset.ReadWrite.All""#;
    let error = McpOAuthAuthProvider::new(provider).on_unauthorized(&refused(403, Some(challenge))).unwrap_err();
    assert!(error.message().contains("sign-in"), "{}", error.message());
    record_mcp_step_up_scope(SERVICE, "Dataset.ReadWrite.All");
    let _no_browser = authorize_mcp_server(&runtime, &server, AuthorizeOptions::default()).unwrap_err();
    let pages = opened.lock().unwrap().clone();
    assert_eq!(scopes(&pages[0]).as_deref(), Some("Dataset.Read.All Dataset.ReadWrite.All"));
    clear_mcp_step_up_scope(Some(SERVICE));

    // 4. Another server's issuer is refused at the first document.
    for issuer in ["https://evil.example.test/tenant", "https://evil.example.test/{tenantid}"] {
        let asked = AtomicUsize::new(0);
        let http = ClosureHttp(|request: &HttpRequest| {
            let answer = if request.url.contains("oauth-protected-resource") {
                json!({ "resource": SERVICE, "authorization_servers": ["https://auth.example.test/tenant"] })
            } else {
                asked.fetch_add(1, Ordering::SeqCst);
                entra_metadata(issuer, "https://evil.example.test")
            };
            Ok(HttpResponse::json(200, &aiden_json::to_string(&answer)))
        });
        let options = DiscoveryOptions { service_url: SERVICE, timeout: Duration::from_secs(5), ..Default::default() };
        let failure = discover_mcp_oauth(&http, &options).unwrap_err();
        assert_eq!(*failure.kind(), FailureKind::IssuerMismatch, "{issuer}");
        assert_eq!(asked.load(Ordering::SeqCst), 1, "{issuer}: no other place is asked");
    }
}
