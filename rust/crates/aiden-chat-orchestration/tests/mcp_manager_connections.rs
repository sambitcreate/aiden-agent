//! `main/services/mcp.ts` `McpManager` over the ported connection seams: live connections go
//! through `GenerationBoundConnectionCache` (`clients`), Settings probes through
//! `GenerationBoundConnectionAttempts` (`statusClients`), and built tools are memoized
//! (`built`) so the passive context meter can count them with `peekBuiltTools` without
//! connecting. The MCP service is an in-process fake behind the manager's fetch seam: the fetch
//! policy, Streamable HTTP transport and client above it are production code.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::mcp::McpManager;
use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use aiden_mcp::fetch_policy::{BytesBody, FetchHeaders, FetchResponse, FetchSend, McpFetch};
use aiden_mcp::rpc::{McpError, McpFuture};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status_events::McpLiveState;
use tokio::sync::watch;

const SERVER_ID: &str = "remote";

/// A Streamable HTTP MCP service answered in process. `initialize` can be held open until the
/// test releases it, so a disconnect can land while a connection attempt is in flight.
struct FakeService {
    initializes: AtomicUsize,
    lists: AtomicUsize,
    gate: watch::Sender<bool>,
    arrived: Mutex<mpsc::Sender<()>>,
    arrivals: Mutex<mpsc::Receiver<()>>,
}

impl FakeService {
    fn new() -> Arc<Self> {
        let (arrived, arrivals) = mpsc::channel();
        Arc::new(Self {
            initializes: AtomicUsize::new(0),
            lists: AtomicUsize::new(0),
            gate: watch::channel(true).0,
            arrived: Mutex::new(arrived),
            arrivals: Mutex::new(arrivals),
        })
    }

    /// Block until the next `initialize` reaches the service.
    fn wait_for_initialize(&self) {
        self.arrivals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv_timeout(Duration::from_secs(10))
            .expect("an initialize request reaches the service");
    }

    /// Hold every later `initialize` until [`FakeService::release`].
    fn hold(&self) {
        self.gate.send_replace(false);
    }

    fn release(&self) {
        self.gate.send_replace(true);
    }

    fn initializes(&self) -> usize {
        self.initializes.load(Ordering::SeqCst)
    }

    /// `initialize` + `tools/list` requests: everything that contacts the service for a
    /// connection or a discovery.
    fn contacts(&self) -> usize {
        self.initializes() + self.lists.load(Ordering::SeqCst)
    }

    fn reply(id: Value, result: Value) -> FetchResponse {
        let mut reply = Object::new();
        reply.insert("jsonrpc", Value::from("2.0"));
        reply.insert("id", id);
        reply.insert("result", result);
        let mut headers = FetchHeaders::new();
        headers.set("content-type", "application/json");
        FetchResponse {
            status: 200,
            status_text: "OK".to_owned(),
            headers,
            body: Some(BytesBody::new(aiden_json::to_string(&Value::Object(reply)).into_bytes())),
        }
    }

    fn empty(status: u16) -> FetchResponse {
        FetchResponse { status, status_text: String::new(), headers: FetchHeaders::new(), body: None }
    }
}

impl McpFetch for FakeService {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async move {
            match request.method.as_str() {
                "POST" => {}
                "DELETE" => return Ok(Self::empty(200)),
                _ => return Ok(Self::empty(405)),
            }
            let body = request.body.as_deref().map(String::from_utf8_lossy).unwrap_or_default();
            let message = aiden_json::parse(&body).unwrap_or(Value::Null);
            let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
            let Some(id) = message.get("id").cloned() else { return Ok(Self::empty(202)) };
            let result = match method.as_str() {
                "initialize" => {
                    self.initializes.fetch_add(1, Ordering::SeqCst);
                    self.arrived.lock().unwrap_or_else(PoisonError::into_inner).send(()).ok();
                    let mut gate = self.gate.subscribe();
                    if gate.wait_for(|open| *open).await.is_err() {
                        return Err(McpError::io("the fake service stopped"));
                    }
                    aiden_json::parse(
                        r#"{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"remote","version":"1"}}"#,
                    )
                    .unwrap()
                }
                "tools/list" => {
                    self.lists.fetch_add(1, Ordering::SeqCst);
                    aiden_json::parse(
                        r#"{"tools":[{"name":"lookup","description":"Look something up.","inputSchema":{"type":"object","properties":{}}}]}"#,
                    )
                    .unwrap()
                }
                _ => Value::Object(Object::new()),
            };
            Ok(Self::reply(id, result))
        })
    }
}

fn server() -> McpServer {
    McpServer {
        id: SERVER_ID.to_owned(),
        name: "Remote".to_owned(),
        transport: McpTransport::Http,
        url: Some("http://127.0.0.1:9/mcp".to_owned()),
        enabled: true,
        ..McpServer::default()
    }
}

fn manager(fake: &Arc<FakeService>) -> (Arc<McpManager>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let servers = vec![server()];
    let manager = Arc::new(McpManager::new(
        Arc::new(move || servers.clone()),
        dir.path().join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        Arc::new(aiden_core::SystemClock::default()),
    ));
    let fetch: Arc<dyn McpFetch> = fake.clone();
    manager.install_http_fetch(fetch);
    (manager, dir)
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn names(tools: &[Arc<dyn aiden_agent_core::AgentTool>]) -> Vec<String> {
    tools.iter().map(|tool| tool.name().to_owned()).collect()
}

/// `getOrConnect` + `disconnect`: an attempt a disconnect superseded mid-connect is never
/// published, its turn gets no tools, and the next turn connects a fresh client.
#[test]
fn a_disconnect_during_an_in_flight_connect_never_publishes_the_stale_client() {
    let fake = FakeService::new();
    let (mcp, _dir) = manager(&fake);
    fake.hold();

    let turn = {
        let mcp = Arc::clone(&mcp);
        std::thread::spawn(move || mcp.turn_tools(None, None, false))
    };
    fake.wait_for_initialize();
    let superseded = mcp.connection_generation(SERVER_ID);
    mcp.disconnect(SERVER_ID);
    assert_ne!(mcp.connection_generation(SERVER_ID), superseded, "the disconnect supersedes the generation");
    fake.release();

    let stale = turn.join().unwrap();
    assert!(stale.tools.is_empty(), "a superseded attempt offers nothing: {:?}", stale.metadata);
    assert!(!mcp.has_existing_connector(SERVER_ID), "the stale client was never published");
    assert!(mcp.peek_built_tools(&ids(&[SERVER_ID])).is_empty());
    let live = mcp.status_registry().get(SERVER_ID).and_then(|status| status.state);
    assert_ne!(live, Some(McpLiveState::Connected), "no connected status for the superseded attempt");

    // The superseded failure is not remembered: the next turn connects at once.
    let fresh = mcp.turn_tools(None, None, false);
    assert_eq!(names(&fresh.tools), vec!["remote__lookup".to_owned()]);
    assert_eq!(fake.initializes(), 2);
    assert!(mcp.has_existing_connector(SERVER_ID));
    assert_eq!(mcp.status_registry().get(SERVER_ID).and_then(|status| status.state), Some(McpLiveState::Connected));
    mcp.disconnect(SERVER_ID);
}

/// `status` → `statusClients.run`: a Settings probe a disconnect superseded mid-connect reports
/// not connected instead of answering for the replacement, and never becomes the live client.
#[test]
fn a_status_probe_superseded_by_a_disconnect_reports_not_connected() {
    let fake = FakeService::new();
    let (mcp, _dir) = manager(&fake);
    fake.hold();

    let probe = {
        let mcp = Arc::clone(&mcp);
        std::thread::spawn(move || mcp.status(SERVER_ID))
    };
    fake.wait_for_initialize();
    let superseded = mcp.status_generation(SERVER_ID);
    mcp.disconnect(SERVER_ID);
    assert_ne!(mcp.status_generation(SERVER_ID), superseded);
    fake.release();

    let view = probe.join().unwrap();
    assert!(!view.connected, "{view:?}");
    assert!(view.error.is_some(), "{view:?}");
    assert!(!mcp.has_existing_connector(SERVER_ID), "a probe never publishes a live connection");

    // A probe after the disconnect runs under the new generation and connects.
    let view = mcp.status(SERVER_ID);
    assert!(view.connected, "{view:?}");
    assert_eq!(view.tools, vec!["lookup".to_owned()]);
    assert!(!mcp.has_existing_connector(SERVER_ID), "the probe's client closed with the probe");
}

/// `peekBuiltTools`: only tools a turn already built, for servers whose lease is still current;
/// it never connects, lists or builds.
#[test]
fn peek_built_tools_returns_only_tools_a_turn_built_without_connecting() {
    let fake = FakeService::new();
    let (mcp, _dir) = manager(&fake);
    let servers = ids(&[SERVER_ID]);

    assert!(mcp.peek_built_tools(&servers).is_empty(), "nothing was built yet");
    assert_eq!(fake.contacts(), 0, "peeking never connects");

    let turn = mcp.turn_tools(None, None, false);
    assert_eq!(names(&turn.tools), vec!["remote__lookup".to_owned()]);
    let contacts = fake.contacts();

    let peeked = mcp.peek_built_tools(&servers);
    assert_eq!(names(&peeked), names(&turn.tools));
    assert!(Arc::ptr_eq(&peeked[0], &turn.tools[0]), "the very tool objects the turn declared");
    assert!(mcp.peek_built_tools(&ids(&["never-built"])).is_empty(), "a server never built has none");

    let context = mcp.peek_built_context_tools(&servers);
    assert_eq!(context.len(), 1);
    assert_eq!(context[0].name, "remote__lookup");
    assert_eq!(context[0].mcp_identity, Some((SERVER_ID.to_owned(), "lookup".to_owned())));
    assert!(context[0].discovery.as_ref().is_some_and(|discovery| discovery.namespace.starts_with("mcp:")));
    assert_eq!(fake.contacts(), contacts, "peeking never connects or lists");

    // Same client, same inventory, same identity and a current lease: the next turn reuses them.
    let again = mcp.turn_tools(None, None, false);
    assert!(Arc::ptr_eq(&again.tools[0], &turn.tools[0]), "built tools are reused, not rebuilt");

    // A disconnect (save, sign-in, key change) drops them.
    mcp.disconnect(SERVER_ID);
    assert!(mcp.peek_built_tools(&servers).is_empty(), "nothing after a disconnect");
    assert!(mcp.peek_built_context_tools(&servers).is_empty());

    // Rebuilt by the next turn, then a configuration publication revokes their lease.
    let rebuilt = mcp.turn_tools(None, None, false);
    assert!(!Arc::ptr_eq(&rebuilt.tools[0], &turn.tools[0]), "a new client builds new tools");
    assert_eq!(names(&mcp.peek_built_tools(&servers)), vec!["remote__lookup".to_owned()]);
    let contacts = fake.contacts();
    mcp.publish_credential_change(SERVER_ID, || Ok(())).unwrap();
    assert!(mcp.peek_built_tools(&servers).is_empty(), "a configuration change leaves the lease stale");
    assert_eq!(fake.contacts(), contacts, "peeking never connects");
    mcp.disconnect(SERVER_ID);
}
