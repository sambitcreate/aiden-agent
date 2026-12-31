//! `aiden mcp login` with Microsoft Entra (main #1268), whose document names the issuer of every
//! tenant at once: the callback of one tenant ends the sign-in, and nothing else does.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_server::serve_parity::credentials::InsightCredentials;
use aiden_server::serve_parity::mcp_and_oauth::{
    McpLoginOptions, http_get, mcp_credential_id, mcp_login, mcp_oauth_binding_for_server,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::mcp_and_oauth::random_loopback;
use super::support::{LoopbackServer, ServedBody, temp_dir};

const SCOPE: &str = "https://api.fabric.example.test/.default";
const TENANT: &str = "/11111111-2222-3333-4444-555555555555/v2.0";

/// A connector whose authorization server names `issuer`, and how often it gave out a token.
async fn entra(issuer: &'static str) -> (LoopbackServer, Arc<AtomicUsize>) {
    let origin = Arc::new(Mutex::new(String::new()));
    let tokens = Arc::new(AtomicUsize::new(0));
    let (at, given) = (Arc::clone(&origin), Arc::clone(&tokens));
    let server = LoopbackServer::start_sync(move |method, path, _headers, body| {
        let origin = at.lock().unwrap().clone();
        let answer = |status, body: Value| (status, "application/json".to_owned(), body.to_string());
        if path.contains("oauth-protected-resource") {
            let server = format!("{origin}/organizations/v2.0");
            let resource = format!("{origin}/mcp");
            return answer(
                200,
                json!({ "resource": resource, "authorization_servers": [server], "scopes_supported": [SCOPE] }),
            );
        }
        if path == "/.well-known/oauth-authorization-server/organizations/v2.0" {
            return answer(
                200,
                json!({
                    "issuer": format!("{origin}{issuer}"),
                    "authorization_endpoint": format!("{origin}/organizations/oauth2/v2.0/authorize"),
                    "token_endpoint": format!("{origin}/organizations/oauth2/v2.0/token"),
                    "registration_endpoint": format!("{origin}/register"),
                    "response_types_supported": ["code"],
                    "authorization_response_iss_parameter_supported": true,
                }),
            );
        }
        match (method.as_str(), path.as_str()) {
            ("POST", "/register") => answer(201, json!({ "client_id": "registered" })),
            ("POST", "/organizations/oauth2/v2.0/token") => {
                let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
                if form.get("resource") != Some(&format!("{origin}/mcp")) {
                    return answer(400, json!({ "error": "invalid_target" }));
                }
                given.fetch_add(1, Ordering::SeqCst);
                answer(200, json!({ "access_token": "entra-token", "token_type": "Bearer", "expires_in": 3600 }))
            }
            _ => answer(404, json!({})),
        }
    })
    .await;
    *origin.lock().unwrap() = server.base_url().clone();
    (server, tokens)
}

async fn saved(agent_dir: &std::path::Path, server: &Value) -> Value {
    let stored = InsightCredentials::new(agent_dir).read(&mcp_credential_id(server)).await.unwrap().unwrap();
    serde_json::from_str(&stored).unwrap()
}

fn connector(server: &LoopbackServer) -> Value {
    json!({
        "id": "fabric", "name": "Fabric", "transport": "http", "enabled": true, "oauth": true,
        "url": format!("{}/mcp", server.base_url()),
    })
}

#[tokio::test]
async fn a_login_accepts_the_issuer_of_one_tenant_and_refuses_every_other() {
    let folder = temp_dir();
    let (server, tokens) = entra("/{tenantid}/v2.0").await;
    let origin = server.base_url().clone();
    let (told, answers) = oneshot::channel();
    let told = Mutex::new(Some(told));
    let given = Arc::clone(&tokens);
    let options = McpLoginOptions {
        open_browser: Some(Arc::new(move |page| {
            let (origin, told, given) = (origin.clone(), told.lock().unwrap().take().unwrap(), Arc::clone(&given));
            tokio::spawn(async move {
                let page = url::Url::parse(&page).unwrap();
                let value = |name: &str| page.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned();
                let (redirect, state) = (value("redirect_uri"), value("state"));
                // Entra refuses a page without a scope.
                assert_eq!((value("scope"), value("resource")), (SCOPE.to_owned(), format!("{origin}/mcp")));
                let tenant = format!("{origin}{TENANT}");
                let attempts: [&[String]; 7] = [
                    &[],
                    &[format!("https://evil.example.test{TENANT}")],
                    &[tenant.replace("v2.0", "v1.0")],
                    &[format!("{tenant}/")],
                    &[format!("{origin}/%7Btenantid%7D/v2.0")],
                    &[tenant.clone(), tenant.clone()],
                    std::slice::from_ref(&tenant),
                ];
                let mut statuses = Vec::new();
                for issuers in attempts {
                    let mut callback = url::Url::parse(&redirect).unwrap();
                    callback.query_pairs_mut().append_pair("code", "accepted").append_pair("state", &state);
                    for issuer in issuers {
                        callback.query_pairs_mut().append_pair("iss", issuer);
                    }
                    let exchanged = given.load(Ordering::SeqCst);
                    statuses.push((http_get(callback.as_str(), None).await.unwrap().0, exchanged));
                }
                told.send(statuses).unwrap();
            });
        })),
        loopback: Some(random_loopback()),
    };
    let done = mcp_login(folder.path(), &connector(&server), options).await.unwrap();
    assert_eq!(done, json!({ "authorized": true }));
    let mut expected = vec![(400, 0); 6];
    expected.push((200, 0));
    assert_eq!(answers.await.unwrap(), expected);
    assert_eq!(tokens.load(Ordering::SeqCst), 1);
    // The answer named no scope, so what was asked for was granted.
    assert_eq!(saved(folder.path(), &connector(&server)).await["grantedScope"], json!(SCOPE));
    server.close();
}

#[tokio::test]
async fn a_login_refuses_a_document_that_names_another_issuer() {
    for issuer in ["/{tenantid}/v1.0", "/{other}/v2.0", TENANT] {
        let folder = temp_dir();
        let (server, tokens) = entra(issuer).await;
        let options = McpLoginOptions {
            open_browser: Some(Arc::new(|page| panic!("a page was opened: {page}"))),
            loopback: Some(random_loopback()),
        };
        let error = mcp_login(folder.path(), &connector(&server), options).await.unwrap_err();
        assert!(error.contains("different issuer"), "{issuer}: {error}");
        assert_eq!(tokens.load(Ordering::SeqCst), 0);
        server.close();
    }
}

/// A connector whose 401 is `challenge` (`{origin}` is its address) and that describes itself only at
/// `/meta/prm`. It keeps every registration and answers a token without a scope.
async fn challenging(challenge: &'static str, scopes: Value) -> (LoopbackServer, Arc<Mutex<Vec<Value>>>) {
    let registrations = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&registrations);
    let server = LoopbackServer::start_with_headers(move |method, path, headers, body| {
        let host = headers.iter().find(|(name, _)| name == "host").map(|(_, host)| host.as_str());
        let origin = format!("http://{}", host.unwrap_or_default());
        let at = |path: &str| format!("{origin}{path}");
        let answer = |status, body: Value| (status, Vec::new(), ServedBody::Whole(body.to_string()));
        let answered = match (method.as_str(), path.as_str()) {
            ("POST", "/mcp") => (
                401,
                vec![("www-authenticate".to_owned(), challenge.replace("{origin}", &origin))],
                ServedBody::Whole(String::new()),
            ),
            ("GET", "/meta/prm") => answer(
                200,
                json!({ "resource": at("/mcp"), "authorization_servers": [at("/idp")], "scopes_supported": scopes }),
            ),
            ("GET", "/.well-known/oauth-authorization-server/idp") => answer(
                200,
                json!({
                    "issuer": at("/idp"), "authorization_endpoint": at("/idp/authorize"),
                    "token_endpoint": at("/idp/token"), "registration_endpoint": at("/idp/register"),
                    "response_types_supported": ["code"],
                }),
            ),
            ("POST", "/idp/register") => {
                kept.lock().unwrap().push(serde_json::from_str(&body).unwrap());
                answer(201, json!({ "client_id": "registered" }))
            }
            ("POST", "/idp/token") => answer(200, json!({ "access_token": "a-token", "token_type": "Bearer" })),
            _ => answer(404, json!({})),
        };
        std::future::ready(answered)
    })
    .await;
    (server, registrations)
}

/// Main runs the desktop's sign-in, which asks for the scope of the 401 before the ones the document
/// lists, and again for what was granted (`mcp-remote-transport.ts`, Pi's `oauth/flow.js` `runFlow`).
#[tokio::test]
async fn a_login_asks_for_the_scope_the_401_names_and_for_what_was_granted_before() {
    let cases = [
        (r#"Bearer resource_metadata="{origin}/meta/prm", scope="api://x/.default""#, "api://x/.default"),
        (r#"Bearer resource_metadata="{origin}/meta/prm", scope="""#, "listed offline_access"),
        (r#"Bearer resource_metadata="{origin}/meta/prm""#, "listed offline_access"),
    ];
    for (challenge, wanted) in cases {
        let folder = temp_dir();
        let (server, registrations) = challenging(challenge, json!(["listed", "offline_access"])).await;
        let connector = connector(&server);
        let last = json!({
            "authorizationBinding": mcp_oauth_binding_for_server(&connector).unwrap(), "grantedScope": "earlier",
        });
        let credentials = InsightCredentials::new(folder.path());
        credentials.write(&mcp_credential_id(&connector), &last.to_string()).await.unwrap();
        let opened = Arc::new(Mutex::new(HashMap::new()));
        let seen = Arc::clone(&opened);
        let options = McpLoginOptions {
            open_browser: Some(Arc::new(move |page| {
                let page: HashMap<_, _> = url::Url::parse(&page).unwrap().query_pairs().into_owned().collect();
                let back = format!("{}?code=c&state={}", page["redirect_uri"], page["state"]);
                *seen.lock().unwrap() = page;
                tokio::spawn(async move { http_get(&back, None).await.unwrap() });
            })),
            loopback: Some(random_loopback()),
        };
        mcp_login(folder.path(), &connector, options).await.unwrap();
        let page = opened.lock().unwrap().clone();
        let asked = format!("earlier {wanted}");
        assert_eq!(page["scope"], asked, "{challenge}");
        assert_eq!(page["resource"], connector["url"].as_str().unwrap());
        assert_eq!(page.get("prompt").map(String::as_str), wanted.contains("offline_access").then_some("consent"));
        assert_eq!(registrations.lock().unwrap()[0]["scope"], json!(wanted));
        assert_eq!(saved(folder.path(), &connector).await["grantedScope"], json!(asked));
        server.close();
    }
}

/// Main ends the sign-in with the reason (`McpOAuthAuthorizationFlow.callback`).
#[tokio::test]
async fn a_login_that_the_person_refuses_ends_at_once() {
    let folder = temp_dir();
    let (server, _registrations) = challenging(r#"Bearer resource_metadata="{origin}/meta/prm""#, json!([])).await;
    let options = McpLoginOptions {
        open_browser: Some(Arc::new(|page| {
            let page: HashMap<_, _> = url::Url::parse(&page).unwrap().query_pairs().into_owned().collect();
            assert_eq!(page.get("scope"), None);
            let back = format!("{}?error=access_denied&state={}", page["redirect_uri"], page["state"]);
            tokio::spawn(async move { http_get(&back, None).await.unwrap() });
        })),
        loopback: Some(random_loopback()),
    };
    let connector = connector(&server);
    let login = mcp_login(folder.path(), &connector, options);
    let error = tokio::time::timeout(std::time::Duration::from_secs(20), login).await.expect("it ends").unwrap_err();
    assert_eq!(error, "Sign-in was denied in the browser.");
    assert_eq!(InsightCredentials::new(folder.path()).list().await.unwrap(), Vec::<String>::new());
    server.close();
}
