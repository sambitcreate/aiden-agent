//! Rust-only: which stored browser sign-in an MCP server may use. Signing in, editing and signing out
//! run through the shipped binary; the connection is the one Bots and serve open.

use std::sync::Arc;
use std::time::Duration;

use aiden_server::serve_parity::credentials::InsightCredentials;
use aiden_server::serve_parity::mcp_and_oauth::{
    CliMcpPool, McpLoginOptions, mcp_credential_id, mcp_login, mcp_oauth_binding_for_server,
};
use aiden_server::serve_parity::sha256_hex;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};

use super::cli_data_safety::Cli;
use super::mcp_and_oauth::{follow_oauth_authorize, random_loopback};
use super::support::{FakeOAuthOptions, FakeOAuthServer, LoopbackServer, real_aiden_command, temp_dir};

fn entry(id: &str, url: &str) -> Value {
    json!({ "id": id, "name": "Remote", "transport": "http", "url": url, "enabled": true, "oauth": true })
}

fn add(cli: &Cli, server: &Value) {
    cli.write("project/server.json", server);
    assert_eq!(cli.json(&["mcp", "add", "server.json"]), json!({ "saved": server["id"] }));
}

/// `aiden mcp login`, with the person's part done by following the printed address.
async fn sign_in(cli: &Cli, id: &str) {
    let command = real_aiden_command(&cli.agent(), &cli.project(), &["mcp", "login", id]);
    let mut child = tokio::process::Command::from(command).kill_on_drop(true).spawn().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let finished = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.starts_with("http://127.0.0.1:") {
                follow_oauth_authorize(line).await;
            }
        }
        let mut answer = String::new();
        child.stdout.take().unwrap().read_to_string(&mut answer).await.unwrap();
        (child.wait().await.unwrap(), answer)
    });
    let (status, answer) = finished.await.expect("aiden mcp login ends");
    assert!(status.success(), "{answer}");
    assert_eq!(serde_json::from_str::<Value>(&answer).unwrap(), json!({ "signedIn": id }));
}

/// Connects as a Bot does and returns the names of the tools.
async fn connect(cli: &Cli, id: &str) -> Result<Vec<String>, String> {
    let pool = CliMcpPool::new(&cli.agent());
    let servers = pool.list_servers().await?;
    let server = servers.iter().find(|server| server["id"] == json!(id)).unwrap();
    let tools = pool.agent_tools(server).await;
    pool.close().await;
    Ok(tools?.into_iter().map(|tool| tool.name).collect())
}

/// The server got no request, with or without a token.
async fn refused_without_a_request(cli: &Cli, id: &str, oauth: &FakeOAuthServer) {
    let requests = || (oauth.seen().mcp_requests.len(), oauth.seen().unauthorized_count);
    let before = requests();
    let error = connect(cli, id).await.unwrap_err();
    assert!(error.contains(&format!("Sign in with aiden mcp login {id}.")), "{error}");
    assert_eq!(requests(), before, "a request went out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_is_not_used_with_another_authorization_server_or_client() {
    let cli = Cli::new();
    let oauth = FakeOAuthServer::start(FakeOAuthOptions::default()).await;
    let server = entry("remote", &oauth.mcp_url());
    let credentials = InsightCredentials::new(&cli.agent());
    add(&cli, &server);
    refused_without_a_request(&cli, "remote", &oauth).await;
    sign_in(&cli, "remote").await;
    assert_eq!(connect(&cli, "remote").await.unwrap(), ["remote__ping"]);

    // Another client of the same authorization server. The sign-in stays, for the way back.
    let mut other_client = server.clone();
    other_client["oauthClientId"] = json!("another-client");
    add(&cli, &other_client);
    refused_without_a_request(&cli, "remote", &oauth).await;
    add(&cli, &server);
    assert_eq!(connect(&cli, "remote").await.unwrap(), ["remote__ping"]);

    // Another authorization server: the sign-in belongs to nothing any more.
    let mut other_authority = server.clone();
    let metadata_url = format!("{}/.well-known/oauth-authorization-server", oauth.base_url());
    other_authority["authServerMetadataUrl"] = json!(metadata_url);
    add(&cli, &other_authority);
    refused_without_a_request(&cli, "remote", &oauth).await;
    assert_eq!(credentials.list().await.unwrap(), Vec::<String>::new());
    oauth.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_servers_at_one_address_are_signed_in_and_out_separately() {
    let cli = Cli::new();
    let oauth = FakeOAuthServer::start(FakeOAuthOptions::default()).await;
    add(&cli, &entry("work", &oauth.mcp_url()));
    add(&cli, &entry("home", &oauth.mcp_url()));
    sign_in(&cli, "work").await;
    refused_without_a_request(&cli, "home", &oauth).await;
    sign_in(&cli, "home").await;
    assert_eq!(cli.json(&["mcp", "logout", "work"]), json!({ "signedOut": "work" }));
    refused_without_a_request(&cli, "work", &oauth).await;
    assert_eq!(connect(&cli, "home").await.unwrap(), ["home__ping"]);
    oauth.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_a_development_build_stored_is_never_used_and_goes_with_its_server() {
    let cli = Cli::new();
    let oauth = FakeOAuthServer::start(FakeOAuthOptions::default()).await;
    let server = entry("remote", &oauth.mcp_url());
    let credentials = InsightCredentials::new(&cli.agent());
    let old_id = format!("mcp-oauth-{}", &sha256_hex(oauth.mcp_url().as_bytes())[..32]);
    let old = json!({
        "authorizationBinding": mcp_oauth_binding_for_server(&server).unwrap(),
        "tokens": { "access_token": oauth.current_access_token(), "token_type": "Bearer" }
    })
    .to_string();
    add(&cli, &server);
    credentials.write(&old_id, &old).await.unwrap();
    refused_without_a_request(&cli, "remote", &oauth).await;

    let current = mcp_credential_id(&server);
    sign_in(&cli, "remote").await;
    assert_eq!(credentials.list().await.unwrap(), [current]);
    for action in ["logout", "remove"] {
        credentials.write(&old_id, &old).await.unwrap();
        cli.json(&["mcp", action, "remote"]);
        assert_eq!(credentials.list().await.unwrap(), Vec::<String>::new(), "{action}");
    }
    oauth.stop();
}

/// A server that knows only `next-token`, renews it for `client` alone, and does not send a new refresh
/// token.
async fn renewing_server(client: &'static str) -> LoopbackServer {
    LoopbackServer::start_sync(move |_, path, headers, body| {
        let answer = |status: u16, body: Value| (status, "application/json".to_owned(), body.to_string());
        let origin = format!("http://{}", headers.get("host").map(String::as_str).unwrap_or_default());
        match path.as_str() {
            "/.well-known/oauth-authorization-server" => {
                let at = |path: &str| format!("{origin}{path}");
                return answer(
                    200,
                    json!({
                        "issuer": origin, "authorization_endpoint": at("/authorize"), "token_endpoint": at("/token"),
                        "response_types_supported": ["code"],
                    }),
                );
            }
            "/token" => {
                let form: Vec<(String, String)> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
                let sent = |name: &str, value: &str| form.contains(&(name.to_owned(), value.to_owned()));
                if !sent("client_id", client) {
                    return answer(401, json!({ "error": "invalid_client" }));
                }
                if !sent("refresh_token", "the-only-one") {
                    return answer(400, json!({ "error": "invalid_grant" }));
                }
                return answer(200, json!({ "access_token": "next-token", "token_type": "Bearer" }));
            }
            "/mcp" => {}
            _ => return answer(404, json!({})),
        }
        if headers.get("authorization").map(String::as_str) != Some("Bearer next-token") {
            return answer(401, json!({}));
        }
        answer(200, json!({ "jsonrpc": "2.0", "id": 1, "result": { "tools": [] } }))
    })
    .await
}

/// The client is the one registered for this sign-in, or the entry's own, which main does not store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_renewed_sign_in_keeps_the_refresh_token_the_answer_leaves_out() {
    for own_client in [false, true] {
        let cli = Cli::new();
        let remote = renewing_server(if own_client { "own-client" } else { "registered" }).await;
        let mut server = entry("remote", &format!("{}/mcp", remote.base_url()));
        if own_client {
            server["oauthClientId"] = json!("own-client");
        }
        add(&cli, &server);
        let credentials = InsightCredentials::new(&cli.agent());
        let mut session = json!({
            "authorizationBinding": mcp_oauth_binding_for_server(&server).unwrap(),
            "grantId": "sign-in-1",
            "tokens": { "access_token": "old-token", "refresh_token": "the-only-one", "token_type": "Bearer" }
        });
        if !own_client {
            session["clientInformation"] = json!({ "client_id": "registered" });
        }
        credentials.write(&mcp_credential_id(&server), &session.to_string()).await.unwrap();
        connect(&cli, "remote").await.unwrap();
        let saved = credentials.read(&mcp_credential_id(&server)).await.unwrap().unwrap();
        let saved: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["tokens"]["access_token"], json!("next-token"));
        assert_eq!(saved["tokens"]["refresh_token"], json!("the-only-one"));
        assert_eq!(saved["grantId"], json!("sign-in-1"));
        remote.close();
    }
}

/// A sign-in and its renewals look for the authorization server at the same places, in the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_is_made_only_where_it_can_be_renewed() {
    let plain = FakeOAuthOptions::default;
    let cases = [
        ("at the first place", plain(), None),
        ("refused there", FakeOAuthOptions { first_place_answers: Some(403), ..plain() }, None),
        ("below the issuer's path", FakeOAuthOptions { issuer_path: "/realms/acme", ..plain() }, None),
        ("not described at all", FakeOAuthOptions { undescribed: true, ..plain() }, None),
        (
            "an error at the first place",
            FakeOAuthOptions { first_place_answers: Some(500), ..plain() },
            Some("OAuth metadata request failed (HTTP 500)"),
        ),
        (
            "for another resource",
            FakeOAuthOptions { other_resource: Some("/other"), ..plain() },
            Some("does not match this MCP server"),
        ),
    ];
    for (what, options, refusal) in cases {
        let cli = Cli::new();
        let oauth = FakeOAuthServer::start(options).await;
        add(&cli, &entry("remote", &oauth.mcp_url()));
        if let Some(refusal) = refusal {
            let refused = cli.refused(&["mcp", "login", "remote"]);
            assert!(refused.contains(refusal), "{what}: {refused}");
            assert_eq!(InsightCredentials::new(&cli.agent()).list().await.unwrap(), Vec::<String>::new(), "{what}");
            continue;
        }
        sign_in(&cli, "remote").await;
        oauth.expire_access_token();
        assert_eq!(connect(&cli, "remote").await.as_deref(), Ok(&["remote__ping".to_owned()][..]), "{what}");
        assert_eq!(oauth.seen().refresh_count, 1, "{what}");
        oauth.stop();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_out_while_the_tokens_are_renewed_stays_signed_out() {
    let cli = Arc::new(Cli::new());
    let signing_out = Arc::clone(&cli);
    let oauth = FakeOAuthServer::start(FakeOAuthOptions {
        before_refresh_response: Some(Arc::new(move || {
            let cli = Arc::clone(&signing_out);
            Box::pin(async move {
                cli.json(&["mcp", "logout", "remote"]);
            })
        })),
        ..FakeOAuthOptions::default()
    })
    .await;
    add(&cli, &entry("remote", &oauth.mcp_url()));
    sign_in(&cli, "remote").await;
    oauth.expire_access_token();
    let error = connect(&cli, "remote").await.unwrap_err();
    assert!(error.contains("aiden mcp login remote"), "{error}");
    assert_eq!(oauth.seen().refresh_count, 1);
    assert_eq!(InsightCredentials::new(&cli.agent()).list().await.unwrap(), Vec::<String>::new());
    oauth.stop();
}

/// rust-only: a browser opens connections it may never use. One of them, open before the redirect, does not
/// hold up the sign-in
#[tokio::test]
async fn a_connection_the_browser_never_uses_does_not_hold_up_a_sign_in() {
    let tmp = temp_dir();
    let oauth = FakeOAuthServer::start(FakeOAuthOptions {
        issue_secret: false,
        require_secret: false,
        ..FakeOAuthOptions::default()
    })
    .await;
    let server = json!({
        "id": "spare",
        "name": "Spare",
        "transport": "http",
        "url": oauth.mcp_url(),
        "enabled": true,
        "oauth": { "enabled": true }
    });
    let spare = Arc::new(std::sync::Mutex::new(None));
    let held = Arc::clone(&spare);
    let options = McpLoginOptions {
        open_browser: Some(Arc::new(move |auth_url| {
            let auth = url::Url::parse(&auth_url).unwrap();
            let redirect = auth.query_pairs().find(|(name, _)| name == "redirect_uri").unwrap().1.into_owned();
            let port = url::Url::parse(&redirect).unwrap().port().unwrap();
            *held.lock().unwrap() = Some(std::net::TcpStream::connect(("127.0.0.1", port)).unwrap());
            tokio::spawn(follow_oauth_authorize(auth_url));
        })),
        loopback: Some(random_loopback()),
    };
    let signed_in = tokio::time::timeout(Duration::from_secs(20), mcp_login(tmp.path(), &server, options)).await;
    assert!(spare.lock().unwrap().is_some(), "the spare connection was open all along");
    signed_in.expect("the sign-in ends").expect("signed in");
    oauth.stop();
}
