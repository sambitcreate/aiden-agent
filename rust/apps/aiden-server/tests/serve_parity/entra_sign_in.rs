//! `aiden mcp login` with Microsoft Entra (main #1268), whose document names the issuer of every
//! tenant at once: the callback of one tenant ends the sign-in, and nothing else does.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_server::serve_parity::mcp_and_oauth::{McpLoginOptions, http_get, mcp_login};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::mcp_and_oauth::random_loopback;
use super::support::{LoopbackServer, temp_dir};

const TENANT: &str = "/11111111-2222-3333-4444-555555555555/v2.0";

/// A connector whose authorization server names `issuer`, and how often it gave out a token.
async fn entra(issuer: &'static str) -> (LoopbackServer, Arc<AtomicUsize>) {
    let origin = Arc::new(Mutex::new(String::new()));
    let tokens = Arc::new(AtomicUsize::new(0));
    let (at, given) = (Arc::clone(&origin), Arc::clone(&tokens));
    let server = LoopbackServer::start_sync(move |method, path, _headers, _body| {
        let origin = at.lock().unwrap().clone();
        let answer = |status, body: Value| (status, "application/json".to_owned(), body.to_string());
        if path.contains("oauth-protected-resource") {
            let server = format!("{origin}/organizations/v2.0");
            return answer(200, json!({ "resource": format!("{origin}/mcp"), "authorization_servers": [server] }));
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
