//! The browser sign-ins of `aiden mcp login` in a turn: used, renewed at their authorization server
//! as main renews them, and ended only by an answer that ends them (`packages/cli/src/mcp.ts`,
//! `main/services/mcp-oauth-provider-core.ts`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;
use aiden_server::serve_parity::credentials::InsightCredentials;
use aiden_server::serve_parity::mcp_and_oauth::{
    client_secret_credential_id, mcp_credential_id, mcp_oauth_binding_for_server,
};
use base64::Engine as _;

use super::connector_changes::{Watched, echo_after};
use super::support::{BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, begin_turn, reply, tool_result_seen};

/// The one client an authorization server knows, and how that client must ask.
#[derive(Clone)]
struct Known {
    id: &'static str,
    secret: Option<&'static str>,
    /// `token_endpoint_auth_methods_supported`.
    method: &'static str,
    /// It describes the connector as a protected resource, and renews only for that resource.
    resource: bool,
    /// The path of its issuer (`<path> as <path in its document>` when they differ), and where it
    /// describes itself. Its other places refuse the request.
    described: (&'static str, &'static str),
}

const DESCRIBED: (&str, &str) = ("", "/.well-known/oauth-authorization-server");
/// No place the server may describe itself at.
const NOWHERE: (&str, &str) = ("", "nowhere");
const PUBLIC: Known = Known { id: "registered", secret: None, method: "none", resource: false, described: DESCRIBED };

/// An authorization server that describes itself, and renews a sign-in only for its client.
pub struct Authority {
    service: Mutex<String>,
    known: Mutex<Known>,
    /// Each refresh token it was shown.
    refreshes: Mutex<Vec<String>>,
    /// What it answers its client.
    renewal: Mutex<Option<(u16, Value)>>,
    /// What happens between a refresh and its answer.
    before_renewal: Mutex<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for Authority {
    fn default() -> Self {
        Self {
            service: Mutex::default(),
            known: Mutex::new(PUBLIC),
            refreshes: Mutex::default(),
            renewal: Mutex::default(),
            before_renewal: Mutex::new(Arc::new(|| {})),
        }
    }
}

impl Authority {
    pub fn answers_for(&self, service: &str) {
        *self.service.lock().unwrap() = service.to_owned();
    }

    /// Its answer to a request to one of its addresses.
    pub fn answer(&self, path: &str, authorization: &str, body: &str) -> Option<(u16, Value)> {
        let service = self.service.lock().unwrap().clone();
        let origin = service.trim_end_matches("/mcp");
        let known = self.known.lock().unwrap().clone();
        let (issuer_path, described_at) = known.described;
        // A server with an issuer for each tenant names them all at once in its document.
        let (selected_path, named_path) = issuer_path.split_once(" as ").unwrap_or((issuer_path, issuer_path));
        let (selected, issuer) = (format!("{origin}{selected_path}"), format!("{origin}{named_path}"));
        match path {
            "/.well-known/oauth-protected-resource/mcp" if known.resource => {
                Some((200, json!({ "resource": service.as_str(), "authorization_servers": [selected.as_str()] })))
            }
            _ if path == described_at => {
                let at = |path: &str| format!("{origin}{path}");
                let description = json!({
                    "issuer": issuer.as_str(), "authorization_endpoint": at("/authorize"), "token_endpoint": at("/token"),
                    "response_types_supported": ["code"], "token_endpoint_auth_methods_supported": [known.method],
                });
                Some((200, description))
            }
            "/token" => Some(self.token(&service, &known, authorization, body)),
            _ if path.starts_with("/.well-known/oauth-authorization-server") => Some((403, json!({}))),
            _ if path.starts_with("/.well-known/") => Some((404, json!({}))),
            _ => None,
        }
    }

    fn token(&self, service: &str, known: &Known, authorization: &str, body: &str) -> (u16, Value) {
        let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
        let field = |name: &str| form.get(name).map(String::as_str);
        self.refreshes.lock().unwrap().push(field("refresh_token").unwrap_or_default().to_owned());
        let by_header = known.secret.filter(|_| known.method == "client_secret_basic").map(|secret| {
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{secret}", known.id)))
        });
        let client = match &by_header {
            Some(header) => authorization == header && field("client_secret").is_none(),
            None => {
                authorization.is_empty()
                    && field("client_id") == Some(known.id)
                    && field("client_secret") == known.secret
            }
        };
        if !client {
            return (401, json!({ "error": "invalid_client" }));
        }
        if field("grant_type") != Some("refresh_token") || field("refresh_token") != Some("one-refresh") {
            return (400, json!({ "error": "invalid_grant" }));
        }
        if field("resource") != known.resource.then_some(service) {
            return (400, json!({ "error": "invalid_target" }));
        }
        let before = Arc::clone(&self.before_renewal.lock().unwrap());
        before();
        self.renewal.lock().unwrap().clone().expect("what the authorization server answers")
    }

    fn knows(&self, client: Known) {
        *self.known.lock().unwrap() = client;
    }

    pub fn renews_with(&self, status: u16, body: Value) {
        *self.renewal.lock().unwrap() = Some((status, body));
    }

    /// Runs `wait` on the thread of each refresh before it is answered.
    pub fn waits_before_it_renews(&self, wait: impl Fn() + Send + Sync + 'static) {
        *self.before_renewal.lock().unwrap() = Arc::new(wait);
    }

    pub fn refreshes(&self) -> Vec<String> {
        self.refreshes.lock().unwrap().clone()
    }
}

/// What `aiden mcp login` of main stores: one sign-in of `web`, and how long its token lasts.
pub async fn sign_in(agent_dir: &Path, mcp: &Watched, grant: &str, access: &str, expires_at: Option<i64>) -> String {
    let registration = json!({ "client_id": "registered" });
    store(agent_dir, mcp, &entry(mcp), Some(registration), (grant, access, expires_at)).await
}

/// As [`sign_in`], for the entry `server` and the client the session has registered.
async fn store(
    agent_dir: &Path,
    mcp: &Watched,
    server: &Value,
    registration: Option<Value>,
    (grant, access, expires_at): (&str, &str, Option<i64>),
) -> String {
    assert_eq!(server.get("url").and_then(Value::as_str), Some(mcp.url()));
    atomic_json(&agent_dir.join("aiden-mcp.json"), &json!([server.clone()])).unwrap();
    let server = plain(server);
    let mut session = serde_json::json!({
        "authorizationBinding": mcp_oauth_binding_for_server(&server).unwrap(),
        "grantId": grant,
        "tokens": {
            "access_token": access, "refresh_token": format!("{grant}-refresh"), "token_type": "Bearer",
            "expires_in": 3600,
        },
    });
    if let Some(registration) = &registration {
        session["clientInformation"] = plain(registration);
    }
    if let Some(expires_at) = expires_at {
        session["expiresAt"] = expires_at.into();
    }
    let id = mcp_credential_id(&server);
    InsightCredentials::new(agent_dir).write(&id, &session.to_string()).await.unwrap();
    id
}

fn plain(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap()
}

fn entry(mcp: &Watched) -> Value {
    json!({ "id": "web", "name": "Web", "enabled": true, "transport": "http", "url": mcp.url(), "oauth": true })
}

fn from_now(ms: i64) -> Option<i64> {
    Some(aiden_server::serve_parity::now_ms() + ms)
}

fn renewed() -> Value {
    json!({ "access_token": "renewed", "token_type": "Bearer", "expires_in": 3600 })
}

/// One turn with `steps`, and what the model was told after each of them.
async fn told(f: &DaemonFixture, chat: &str, steps: Vec<StepFn>) -> Vec<String> {
    let (before, count) = (f.server.request_count(), steps.len());
    for step in steps {
        f.server.push_step(step);
    }
    f.server.push_step(reply("Finished"));
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat, BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle(chat).await;
    f.server.request_bodies()[before + 1..=before + count].iter().map(tool_result_seen).collect()
}

/// rust-only: a turn uses the sign-in of `aiden mcp login`, renews it before it ends or once it is
/// refused, and saves it for the next turn (packages/cli/src/mcp.ts:700-760)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_uses_and_renews_the_saved_sign_in() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let mcp = Watched::start();
    mcp.authority().renews_with(200, renewed());
    mcp.accept(&["current", "renewed"]);

    let _ = sign_in(&f.dir, &mcp, "one", "current", from_now(3_600_000)).await;
    assert!(told(&f, "current", vec![echo_after(|| {})]).await[0].contains("echoed"));
    assert_eq!((mcp.calls(), mcp.authority().refreshes()), (vec!["/mcp Bearer current".to_owned()], Vec::new()));

    for (index, (access, expires_at)) in [("current", from_now(5_000)), ("refused", None)].into_iter().enumerate() {
        let _ = sign_in(&f.dir, &mcp, "one", access, expires_at).await;
        for next in ["renews", "keeps"] {
            let told = told(&f, &format!("{next}-{index}"), vec![echo_after(|| {})]).await;
            assert!(told[0].contains("echoed"), "{}", told[0]);
            assert_eq!(mcp.calls().last().unwrap(), "/mcp Bearer renewed");
        }
        assert_eq!(mcp.authority().refreshes(), vec!["one-refresh"; index + 1]);
    }
    f.daemon.stop().await;
}

/// rust-only: another sign-in or a sign-out between two calls counts for the second one
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_changed_during_a_turn_counts_for_the_next_call() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let mcp = Watched::start();
    mcp.accept(&["first", "second"]);
    let _ = sign_in(&f.dir, &mcp, "one", "first", None).await;
    let runtime = tokio::runtime::Handle::current();
    let (again, other_runtime) = ((f.dir.clone(), mcp.clone()), runtime.clone());
    let sign_in_again = move || {
        let (dir, mcp) = again;
        let _ = other_runtime.block_on(sign_in(&dir, &mcp, "two", "second", None));
    };
    let (dir, server) = (f.dir.clone(), plain(&entry(&mcp)));
    let sign_out = move || {
        let credentials = InsightCredentials::new(&dir);
        runtime.block_on(credentials.delete(&mcp_credential_id(&server))).unwrap();
    };
    let steps = vec![echo_after(|| {}), echo_after(sign_in_again), echo_after(sign_out)];
    let told = told(&f, "sign-ins", steps).await;
    assert!(told[0].contains("echoed") && told[1].contains("echoed"), "{told:?}");
    assert!(told[2].contains("Sign in with aiden mcp login web."), "{}", told[2]);
    assert_eq!(mcp.calls(), ["/mcp Bearer first", "/mcp Bearer second"]);
    assert_eq!(mcp.connections(), ["Bearer first", "Bearer second"], "no account goes on in another's session");
    f.daemon.stop().await;
}

/// rust-only: a sign-in is renewed as main stores it: by the registration in the session, or the client of the entry,
/// whose secret has its own place and which the session does not repeat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_renews_as_the_client_the_sign_in_was_made_with() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let marker = format!("aiden-secret:v1:{}", "ab".repeat(16));
    InsightCredentials::new(&f.dir).write(&client_secret_credential_id(&marker), "own secret").await.unwrap();
    let registered = |secret: Option<&str>, method: Option<&str>| {
        let mut client = json!({ "client_id": "registered", "redirect_uris": ["http://127.0.0.1/callback"] });
        let fields = client.as_object_mut().unwrap();
        secret.map(|secret| fields.insert("client_secret", json!(secret)));
        method.map(|method| fields.insert("token_endpoint_auth_method", json!(method)));
        Some(client)
    };
    let (basic, post) = ("client_secret_basic", "client_secret_post");
    let known = |id, secret, method| Known { id, secret, method, ..PUBLIC };
    let realm = Known {
        resource: true,
        described: ("/realms/acme", "/realms/acme/.well-known/openid-configuration"),
        ..PUBLIC
    };
    let entra = Known {
        resource: true,
        described: (
            "/organizations/v2.0 as /{tenantid}/v2.0",
            "/.well-known/oauth-authorization-server/organizations/v2.0",
        ),
        ..PUBLIC
    };
    let undescribed = Known { described: NOWHERE, ..known("registered", Some("s"), "client_secret_basic") };
    let second_place = Known { described: ("", "/.well-known/openid-configuration"), ..PUBLIC };
    let cases = [
        ("registered, public", registered(None, None), PUBLIC),
        ("registered, by header", registered(Some("s"), Some(basic)), known("registered", Some("s"), basic)),
        ("registered, no method named", registered(Some("s"), None), known("registered", Some("s"), basic)),
        ("registered, in the form", registered(Some("s"), Some(post)), known("registered", Some("s"), post)),
        ("registered, for one resource", registered(None, None), Known { resource: true, ..PUBLIC }),
        ("registered, described below the issuer's path", registered(None, None), realm),
        ("registered, with the template of every tenant", registered(None, None), entra),
        ("registered, refused at the first place", registered(None, None), second_place),
        ("registered, not described", registered(None, None), Known { described: NOWHERE, ..PUBLIC }),
        ("registered, with a secret, not described", registered(Some("s"), None), undescribed),
        ("the entry's, by header", None, known("own-client", Some("own secret"), basic)),
        ("the entry's, in the form", None, known("own-client", Some("own secret"), post)),
        ("the entry's, public", None, known("own-client", None, "none")),
    ];
    for (index, (what, registration, known)) in cases.into_iter().enumerate() {
        let mcp = Watched::start();
        mcp.accept(&["renewed"]);
        mcp.authority().renews_with(200, renewed());
        let mut server = entry(&mcp);
        if registration.is_none() {
            let fields = server.as_object_mut().unwrap();
            fields.insert("oauthClientId", json!(known.id));
            known.secret.map(|_| fields.insert("oauthClientSecret", json!(marker.as_str())));
        }
        mcp.authority().knows(known);
        let id = store(&f.dir, &mcp, &server, registration.clone(), ("one", "refused", None)).await;
        let told = told(&f, &format!("client-{index}"), vec![echo_after(|| {})]).await;
        assert!(told[0].contains("echoed"), "{what}: {}", told[0]);
        assert_eq!(mcp.calls(), ["/mcp Bearer renewed"], "{what}");
        assert_eq!(mcp.authority().refreshes(), ["one-refresh"], "{what}");
        let saved = saved(&f.dir, &id).await;
        let tokens = saved.get("tokens").unwrap();
        assert_eq!(tokens.get("access_token"), Some(&json!("renewed")), "{what}");
        assert_eq!(tokens.get("refresh_token"), Some(&json!("one-refresh")), "{what}");
        assert_eq!(saved.get("clientInformation"), registration.as_ref(), "{what}");
    }
    f.daemon.stop().await;
}

/// rust-only: a sign-in without any client is neither sent nor deleted
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_without_a_client_is_kept_and_not_sent() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let mcp = Watched::start();
    mcp.accept(&["current"]);
    let id = store(&f.dir, &mcp, &entry(&mcp), None, ("one", "current", None)).await;
    let before = saved(&f.dir, &id).await;
    let revoked = mcp.clone();
    let told = told(&f, "nobody", vec![echo_after(move || revoked.accept(&["another"]))]).await;
    assert!(told[0].contains("Sign in with aiden mcp login web."), "{}", told[0]);
    assert_eq!(mcp.authority().refreshes(), Vec::<String>::new());
    assert_eq!(saved(&f.dir, &id).await, before);
    f.daemon.stop().await;
}

/// rust-only: only an answer that ends the sign-in ends it, whatever its status is; after any other
/// one the sign-in stays, and its token is used until the connector refuses it. A refusal without an
/// OAuth error ends it only at an address the server itself named: a guessed one may be wrong.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_that_cannot_be_renewed_says_what_to_do() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let mcp = Watched::start();
    let error = |code: &str| json!({ "error": code });
    let cases = [
        (503, json!({}), DESCRIBED, true),
        (429, json!({}), DESCRIBED, true),
        (400, error("invalid_request"), DESCRIBED, true),
        (400, error("temporarily_unavailable"), DESCRIBED, true),
        (400, error("invalid_target"), DESCRIBED, true),
        (400, error("Something else!"), DESCRIBED, true),
        (400, error("invalid_grant"), DESCRIBED, false),
        (200, error("invalid_grant"), DESCRIBED, false),
        (503, error("invalid_client"), DESCRIBED, false),
        (400, error("unauthorized_client"), DESCRIBED, false),
        (403, json!({}), DESCRIBED, false),
        (403, json!({}), NOWHERE, true),
        (404, json!({}), NOWHERE, true),
        (429, json!({}), NOWHERE, true),
        (200, json!("<html>"), NOWHERE, true),
        (404, error("not_found"), NOWHERE, true),
        (400, error("invalid_grant"), NOWHERE, false),
        (401, error("invalid_client"), NOWHERE, false),
    ];
    for (index, (status, answer, described, kept)) in cases.into_iter().enumerate() {
        let what = format!("{status} {answer:?} {described:?}");
        mcp.authority().knows(Known { described, ..PUBLIC });
        mcp.accept(&["current"]);
        mcp.authority().renews_with(status, answer);
        // Due for a renewal, which fails: a token that still holds is used.
        let id = store(
            &f.dir,
            &mcp,
            &entry(&mcp),
            Some(json!({ "client_id": "registered" })),
            ("one", "current", from_now(5_000)),
        )
        .await;
        let before = saved(&f.dir, &id).await;
        if kept {
            let calls = mcp.calls().len();
            let told = told(&f, &format!("early-{index}"), vec![echo_after(|| {})]).await;
            assert!(told[0].contains("echoed"), "{what}: {}", told[0]);
            assert_eq!(mcp.calls().len(), calls + 1, "{what}");
            assert_eq!(saved(&f.dir, &id).await, before, "{what}");
        }
        let _ = sign_in(&f.dir, &mcp, "one", "current", None).await;
        let before = saved(&f.dir, &id).await;
        let revoked = mcp.clone();
        let steps = vec![echo_after(|| {}), echo_after(move || revoked.accept(&["another"]))];
        let told = told(&f, &format!("refused-{index}"), steps).await;
        assert!(told[0].contains("echoed"), "{what}: {told:?}");
        assert_eq!(told[1].contains("Sign in with aiden mcp login web."), !kept, "{what}: {}", told[1]);
        assert_eq!(told[1].contains("renew the sign-in for this MCP server right now"), kept, "{what}: {}", told[1]);
        assert!(!told[1].contains("one-refresh"), "{what}: {}", told[1]);
        let after = saved(&f.dir, &id).await;
        if kept {
            assert_eq!(after, before, "{what}");
        } else {
            assert_eq!(after.get("tokens"), None, "{what}");
            // A client the server does not know any more is registered again; a dead grant keeps it.
            assert_eq!(after.get("clientInformation").is_some(), !what.contains("_client"), "{what}");
        }
    }
    f.daemon.stop().await;
}

async fn saved(agent_dir: &Path, id: &str) -> Value {
    aiden_json::parse(&InsightCredentials::new(agent_dir).read(id).await.unwrap().unwrap()).unwrap()
}
