//! A connector changed with `aiden mcp` while a turn uses it: every call goes by the entry and the
//! sign-in as they are then.

use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;
use aiden_server::serve_parity::credentials::InsightCredentials;
use aiden_server::serve_parity::mcp_and_oauth::{mcp_credential_id, mcp_oauth_binding_for_server};

use super::http_mcp::{HttpMcp, Mcp};
use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, begin_turn, call_tool, reply, tool_result_seen,
};

/// A connector that checks who calls it, with the authorization server its sign-ins are renewed at.
#[derive(Clone)]
pub struct Watched {
    mcp: HttpMcp,
    log: Arc<Log>,
}

#[derive(Default)]
struct Log {
    /// The path and `authorization` header of each `tools/call` it ran.
    calls: Mutex<Vec<String>>,
    /// The `authorization` header each connection began with.
    connections: Mutex<Vec<String>>,
    /// The `authorization` headers it takes; every request passes while there are none.
    accepted: Mutex<Vec<String>>,
    /// Each refresh token its authorization server was shown.
    refreshes: Mutex<Vec<String>>,
    /// What that server answers.
    renewal: Mutex<Option<(u16, Value)>>,
}

impl Log {
    fn gate(&self, path: &str, authorization: &str, body: &str) -> Option<(u16, Value)> {
        if path == "/token" {
            let mut form = url::form_urlencoded::parse(body.as_bytes()).into_owned();
            let token = form.find(|(name, _)| name == "refresh_token").map(|(_, token)| token);
            self.refreshes.lock().unwrap().push(token.unwrap_or_default());
            return self.renewal.lock().unwrap().clone();
        }
        let accepted = self.accepted.lock().unwrap();
        if !accepted.is_empty() && !accepted.iter().any(|accepted| accepted == authorization) {
            return Some((401, json!({})));
        }
        if body.contains(r#""method":"initialize""#) {
            self.connections.lock().unwrap().push(authorization.to_owned());
        }
        if body.contains("tools/call") {
            self.calls.lock().unwrap().push(format!("{path} {authorization}"));
        }
        None
    }
}

impl Watched {
    pub fn start() -> Self {
        let log = Arc::new(Log::default());
        let gate = Arc::clone(&log);
        Self {
            mcp: HttpMcp::behind(
                Mcp::KeepsItsStreamOpen,
                Arc::new(move |path, authorization, body| gate.gate(path, authorization, body)),
            ),
            log,
        }
    }

    fn url(&self) -> &str {
        self.mcp.url()
    }

    pub fn calls(&self) -> Vec<String> {
        self.log.calls.lock().unwrap().clone()
    }

    fn accept(&self, tokens: &[&str]) {
        *self.log.accepted.lock().unwrap() = tokens.iter().map(|token| format!("Bearer {token}")).collect();
    }

    fn renews_with(&self, status: u16, body: Value) {
        *self.log.renewal.lock().unwrap() = Some((status, body));
    }

    fn refreshes(&self) -> Vec<String> {
        self.log.refreshes.lock().unwrap().clone()
    }
}

/// Calls the connector's `echo` after `change` has run.
pub fn echo_after(change: impl FnOnce() + Send + 'static) -> StepFn {
    Box::new(move |stream, request, headers| {
        change();
        let tools = request.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
        let name = |tool: &Value| Some(tool.get("function")?.get("name")?.as_str()?.to_owned());
        let echo = tools.iter().filter_map(name).find(|name| name.contains("echo")).expect("the connector's tool");
        call_tool(&echo, json!({}))(stream, request, headers);
    })
}

/// The connector with a key, and four ways it stops being that connector.
pub fn changed_lists(mcp: &Watched) -> (Value, [(&'static str, Value); 4]) {
    let entry = |key: &str, value: Value| {
        let mut entry = json!({
            "id": "web", "name": "Web", "enabled": true, "transport": "http", "url": mcp.url(),
            "headers": { "authorization": "Bearer first" },
        });
        entry.as_object_mut().unwrap().insert(key, value);
        json!([entry])
    };
    let elsewhere = mcp.url().replace("/mcp", "/other");
    let changes = [
        ("removed", json!([])),
        ("switched off", entry("enabled", json!(false))),
        ("moved", entry("url", json!(elsewhere))),
        ("another key", entry("headers", json!({ "authorization": "Bearer second" }))),
    ];
    (entry("enabled", json!(true)), changes)
}

/// rust-only: a connector that is removed, switched off or changed between two calls takes no more of
/// them, neither at its old address nor at its new one (packages/cli/src/mcp.ts, `connection`)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connector_changed_during_a_turn_takes_no_more_calls() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let mcp = Watched::start();
    let (listed, changes) = changed_lists(&mcp);
    let file = f.dir.join("aiden-mcp.json");
    for (index, (what, list)) in changes.into_iter().enumerate() {
        atomic_json(&file, &listed).unwrap();
        let target = file.clone();
        f.server.push_step(echo_after(|| {}));
        f.server.push_step(echo_after(move || atomic_json(&target, &list).unwrap()));
        f.server.push_step(reply("Finished"));
        let chat = format!("changed-{index}");
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, &chat, BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle(&chat).await;
        let requests = f.server.request_bodies();
        let (first, second) = (tool_result_seen(&requests[index * 3 + 1]), tool_result_seen(&requests[index * 3 + 2]));
        assert!(first.contains("echoed"), "{what}: {first}");
        assert!(second.contains("MCP connection changed or was disabled."), "{what}: {second}");
        assert_eq!(mcp.calls(), vec!["/mcp Bearer first"; index + 1], "{what}");
    }
    f.daemon.stop().await;
}

/// What `aiden mcp login` stores: one sign-in of `web`, and how long its token lasts.
async fn sign_in(agent_dir: &Path, mcp: &Watched, grant: &str, access: &str, expires_at: Option<i64>) {
    let server = json!([entry(mcp)]);
    atomic_json(&agent_dir.join("aiden-mcp.json"), &server).unwrap();
    let server: serde_json::Value = serde_json::from_str(&aiden_json::to_string(&entry(mcp))).unwrap();
    let session = serde_json::json!({
        "authorizationBinding": mcp_oauth_binding_for_server(&server).unwrap(),
        "grantId": grant,
        "tokenEndpoint": mcp.url().replace("/mcp", "/token"),
        "clientInformation": { "client_id": "registered" },
        "tokens": {
            "access_token": access, "refresh_token": format!("{grant}-refresh"), "token_type": "Bearer",
            "expires_in": 3600,
        },
        "expiresAt": expires_at,
    });
    InsightCredentials::new(agent_dir).write(&mcp_credential_id(&server), &session.to_string()).await.unwrap();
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
    mcp.renews_with(200, renewed());
    mcp.accept(&["current", "renewed"]);

    sign_in(&f.dir, &mcp, "one", "current", from_now(3_600_000)).await;
    assert!(told(&f, "current", vec![echo_after(|| {})]).await[0].contains("echoed"));
    assert_eq!((mcp.calls(), mcp.refreshes()), (vec!["/mcp Bearer current".to_owned()], Vec::new()));

    for (index, (access, expires_at)) in [("current", from_now(5_000)), ("refused", None)].into_iter().enumerate() {
        sign_in(&f.dir, &mcp, "one", access, expires_at).await;
        for next in ["renews", "keeps"] {
            let told = told(&f, &format!("{next}-{index}"), vec![echo_after(|| {})]).await;
            assert!(told[0].contains("echoed"), "{}", told[0]);
            assert_eq!(mcp.calls().last().unwrap(), "/mcp Bearer renewed");
        }
        assert_eq!(mcp.refreshes(), vec!["one-refresh"; index + 1]);
    }
    f.daemon.stop().await;
}

/// rust-only: another sign-in or a sign-out between two calls counts for the second one
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_changed_during_a_turn_counts_for_the_next_call() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let mcp = Watched::start();
    mcp.accept(&["first", "second"]);
    sign_in(&f.dir, &mcp, "one", "first", None).await;
    let runtime = tokio::runtime::Handle::current();
    let (again, other_runtime) = ((f.dir.clone(), mcp.clone()), runtime.clone());
    let sign_in_again = move || {
        let (dir, mcp) = again;
        other_runtime.block_on(sign_in(&dir, &mcp, "two", "second", None));
    };
    let (dir, server) = (f.dir.clone(), serde_json::from_str(&aiden_json::to_string(&entry(&mcp))).unwrap());
    let sign_out = move || {
        let credentials = InsightCredentials::new(&dir);
        runtime.block_on(credentials.delete(&mcp_credential_id(&server))).unwrap();
    };
    let steps = vec![echo_after(|| {}), echo_after(sign_in_again), echo_after(sign_out)];
    let told = told(&f, "sign-ins", steps).await;
    assert!(told[0].contains("echoed") && told[1].contains("echoed"), "{told:?}");
    assert!(told[2].contains("Sign in with aiden mcp login web."), "{}", told[2]);
    assert_eq!(mcp.calls(), ["/mcp Bearer first", "/mcp Bearer second"]);
    let connections = mcp.log.connections.lock().unwrap().clone();
    assert_eq!(connections, ["Bearer first", "Bearer second"], "no account goes on in another's session");
    f.daemon.stop().await;
}

/// rust-only: a refused renewal ends the sign-in and says so; one that fails for a moment keeps it
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_that_cannot_be_renewed_says_what_to_do() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let mcp = Watched::start();
    mcp.accept(&["current"]);
    let credentials = InsightCredentials::new(&f.dir);
    let id = mcp_credential_id(&serde_json::from_str(&aiden_json::to_string(&entry(&mcp))).unwrap());
    for (index, (status, answer, kept)) in
        [(503, json!({}), true), (400, json!({ "error": "invalid_grant" }), false)].into_iter().enumerate()
    {
        sign_in(&f.dir, &mcp, "one", "current", None).await;
        mcp.renews_with(status, answer);
        let (revoked, accepted) = (mcp.clone(), mcp.clone());
        let steps = vec![echo_after(|| {}), echo_after(move || revoked.accept(&["another"]))];
        let told = told(&f, &format!("refused-{index}"), steps).await;
        accepted.accept(&["current"]);
        assert!(told[0].contains("echoed"), "{told:?}");
        assert_eq!(told[1].contains("Sign in with aiden mcp login web."), !kept, "{}", told[1]);
        assert!(!told[1].contains("one-refresh"), "{}", told[1]);
        let saved = credentials.read(&id).await.unwrap().unwrap();
        assert_eq!(saved.contains("one-refresh"), kept, "{index}");
        assert_eq!(mcp.calls().len(), index + 1);
    }
    f.daemon.stop().await;
}
