//! A connector changed with `aiden mcp` while a turn uses it: every call goes by the entry as it is
//! then.

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;

use super::connector_sign_ins::Authority;
use super::http_mcp::{HttpMcp, Mcp};
use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, begin_turn, call_tool, reply, tool_result_seen,
};

/// A connector that checks who calls it, at the address of its [`Authority`].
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
    authority: Authority,
}

impl Log {
    fn gate(&self, path: &str, authorization: &str, body: &str) -> Option<(u16, Value)> {
        if let Some(answer) = self.authority.answer(path, authorization, body) {
            return Some(answer);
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
        let mcp = HttpMcp::behind(
            Mcp::KeepsItsStreamOpen,
            Arc::new(move |path, authorization, body| gate.gate(path, authorization, body)),
        );
        log.authority.answers_for(mcp.url());
        Self { mcp, log }
    }

    pub fn url(&self) -> &str {
        self.mcp.url()
    }

    pub fn calls(&self) -> Vec<String> {
        self.log.calls.lock().unwrap().clone()
    }

    pub fn accept(&self, tokens: &[&str]) {
        *self.log.accepted.lock().unwrap() = tokens.iter().map(|token| format!("Bearer {token}")).collect();
    }

    /// The `authorization` header each connection began with.
    pub fn connections(&self) -> Vec<String> {
        self.log.connections.lock().unwrap().clone()
    }

    pub fn authority(&self) -> &Authority {
        &self.log.authority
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
