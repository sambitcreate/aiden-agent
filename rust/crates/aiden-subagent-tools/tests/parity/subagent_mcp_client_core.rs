//! port-of: main/services/subagents/subagent-mcp-client-core.test.ts
//!
//! Like the TS file, every case drives the production `with_isolated_subagent_mcp_client_core`
//! with the TS harness's scripted client and dependencies; "real child calls…" runs the production
//! `McpClientIsolatedAdapter` over a real MCP client talking to a wire-level MCP server.

use std::any::Any;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_mcp::rpc::{McpClient, McpFuture, Transport};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::testing::{FixtureServer, ServerReply, in_memory_transport_pair, tools_capability};
use aiden_subagent_tools::abort::CancellationReasonExt;
use aiden_subagent_tools::mcp::client_core::{
    IsolatedMcpRequestOptions, IsolatedSubagentMcpClient, IsolatedSubagentMcpClientDependencies, ListToolsPage,
    MAX_CHILD_STRUCTURED_BYTES, MAX_SUBAGENT_MCP_CLIENT_REDACTORS, MakeTransportOptions, McpClientIsolatedAdapter,
    RegisterRedactorFn, SUBAGENT_MCP_CLIENT_CLOSE_GRACE_MS, SUBAGENT_MCP_REQUEST_TIMEOUT_MS,
    SubagentMcpConfigurationLease, with_isolated_subagent_mcp_client_core,
};
use aiden_subagent_tools::mcp::credential_core::SubagentMcpCredentialBoundary;
use aiden_subagent_tools::mcp::read::{FenceFn, SubagentMcpClientPort, SubagentMcpRemoteTool};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Events = Arc<Mutex<Vec<String>>>;

fn server() -> McpServer {
    McpServer {
        id: "server-one".to_owned(),
        name: "Server One".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://mcp.example.test".to_owned()),
        headers: BTreeMap::from([("authorization".to_owned(), "private".to_owned())]),
        enabled: true,
        ..McpServer::default()
    }
}

fn boundary(
    revision: String,
    redact: impl Fn(&str) -> String + Send + Sync + 'static,
) -> SubagentMcpCredentialBoundary {
    SubagentMcpCredentialBoundary::from_parts(revision, Arc::new(redact))
}

fn echo_secret_boundary() -> SubagentMcpCredentialBoundary {
    boundary("c".repeat(64), |text| text.split("echo-secret").collect::<Vec<_>>().join("[REDACTED]"))
}

fn tool(value: Value) -> SubagentMcpRemoteTool {
    aiden_json::from_value(value).unwrap()
}

fn tools_json(tools: &[SubagentMcpRemoteTool]) -> Value {
    aiden_json::to_value(tools).unwrap()
}

/// TS `IsolatedSubagentMcpClient`: every method scripted.
#[derive(Clone)]
struct ScriptClient {
    connect: Arc<dyn Fn(IsolatedMcpRequestOptions) -> BoxFuture<Result<(), String>> + Send + Sync>,
    close: Arc<dyn Fn() -> BoxFuture<Result<(), String>> + Send + Sync>,
    list_tools: Arc<
        dyn Fn(Option<String>, IsolatedMcpRequestOptions) -> BoxFuture<Result<ListToolsPage, String>> + Send + Sync,
    >,
    call_tool: Arc<dyn Fn(IsolatedMcpRequestOptions, FenceFn) -> BoxFuture<Result<Value, String>> + Send + Sync>,
    inventory_revision: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
}

#[async_trait]
impl IsolatedSubagentMcpClient for ScriptClient {
    fn inventory_revision(&self) -> u64 {
        self.inventory_revision.as_ref().map_or(0, |revision| revision())
    }
    async fn connect(&self, _transport: Box<dyn Any + Send>, options: IsolatedMcpRequestOptions) -> Result<(), String> {
        (self.connect)(options).await
    }
    async fn close(&self) -> Result<(), String> {
        (self.close)().await
    }
    async fn list_tools(
        &self,
        cursor: Option<String>,
        options: IsolatedMcpRequestOptions,
    ) -> Result<ListToolsPage, String> {
        (self.list_tools)(cursor, options).await
    }
    async fn call_tool(
        &self,
        _name: &str,
        _arguments: Object,
        options: IsolatedMcpRequestOptions,
        before_send: FenceFn,
    ) -> Result<Value, String> {
        (self.call_tool)(options, before_send).await
    }
}

fn ready<T: Send + 'static>(value: T) -> BoxFuture<T> {
    Box::pin(async move { value })
}

/// A client that does nothing (the TS `{ connect: async () => undefined, ... }` literals).
fn quiet_client() -> ScriptClient {
    ScriptClient {
        connect: Arc::new(|_| ready(Ok(()))),
        close: Arc::new(|| ready(Ok(()))),
        list_tools: Arc::new(|_, _| ready(Ok(ListToolsPage { tools: Vec::new(), next_cursor: None }))),
        call_tool: Arc::new(|_, _| ready(Ok(json!({ "content": [] })))),
        inventory_revision: None,
    }
}

type Active = Arc<dyn Fn() -> bool + Send + Sync>;

/// TS `IsolatedSubagentMcpClientDependencies`, every member overridable like `h.dependencies.x = …`.
#[derive(Clone)]
struct Deps {
    create_client: Arc<dyn Fn() -> Arc<dyn IsolatedSubagentMcpClient> + Send + Sync>,
    resolve_auth: Arc<dyn Fn(McpServer, Active) -> BoxFuture<Result<McpServer, String>> + Send + Sync>,
    resolve_credential_boundary:
        Arc<dyn Fn() -> BoxFuture<Result<SubagentMcpCredentialBoundary, String>> + Send + Sync>,
    make_transport: Arc<dyn Fn(Active, MakeTransportOptions) -> Result<Box<dyn Any + Send>, String> + Send + Sync>,
    with_configured: Arc<dyn Fn(McpServer, Active) -> Result<(), String> + Send + Sync>,
    report_output_schema_diagnostic: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

#[async_trait]
impl IsolatedSubagentMcpClientDependencies for Deps {
    fn create_client(&self) -> Arc<dyn IsolatedSubagentMcpClient> {
        (self.create_client)()
    }
    async fn resolve_auth(&self, server: &McpServer, active: Active) -> Result<McpServer, String> {
        (self.resolve_auth)(server.clone(), active).await
    }
    async fn resolve_credential_boundary(
        &self,
        _server: &McpServer,
        _signal: &CancellationToken,
    ) -> Result<SubagentMcpCredentialBoundary, String> {
        (self.resolve_credential_boundary)().await
    }
    fn make_transport(
        &self,
        _server: &McpServer,
        active: Active,
        options: MakeTransportOptions,
    ) -> Result<Box<dyn Any + Send>, String> {
        (self.make_transport)(active, options)
    }
    async fn with_configured(
        &self,
        server: &McpServer,
        active: Active,
        operation: Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, String>> + Send>>,
    ) -> Result<Box<dyn Any + Send>, String> {
        (self.with_configured)(server.clone(), active)?;
        operation.await
    }
    fn report_output_schema_diagnostic(&self, diagnostic: &str) {
        if let Some(report) = &self.report_output_schema_diagnostic {
            report(diagnostic);
        }
    }
}

/// TS `configurationLease`.
struct Lease {
    signal: CancellationToken,
    assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

impl SubagentMcpConfigurationLease for Lease {
    fn signal(&self) -> CancellationToken {
        self.signal.clone()
    }
    fn assert_current(&self) -> Result<(), String> {
        (self.assert_current)()
    }
}

struct Harness {
    dependencies: Deps,
    configuration_lease: Arc<Lease>,
    events: Events,
    request_signals: Arc<Mutex<Vec<CancellationToken>>>,
    transport_policy: Arc<Mutex<Vec<bool>>>,
}

fn push(events: &Events, event: &str) {
    events.lock().unwrap().push(event.to_owned());
}

fn harness() -> Harness {
    let events: Events = Arc::default();
    let request_signals: Arc<Mutex<Vec<CancellationToken>>> = Arc::default();
    let transport_policy: Arc<Mutex<Vec<bool>>> = Arc::default();
    let client = {
        let (connect_events, connect_signals) = (Arc::clone(&events), Arc::clone(&request_signals));
        let close_events = Arc::clone(&events);
        let (list_events, list_signals) = (Arc::clone(&events), Arc::clone(&request_signals));
        let (call_events, call_signals) = (Arc::clone(&events), Arc::clone(&request_signals));
        ScriptClient {
            connect: Arc::new(move |options| {
                push(&connect_events, "connect");
                connect_signals.lock().unwrap().push(options.signal);
                assert_eq!(options.timeout_ms, SUBAGENT_MCP_REQUEST_TIMEOUT_MS);
                ready(Ok(()))
            }),
            close: Arc::new(move || {
                push(&close_events, "close");
                ready(Ok(()))
            }),
            list_tools: Arc::new(move |_, options| {
                push(&list_events, "list");
                list_signals.lock().unwrap().push(options.signal);
                assert_eq!(options.timeout_ms, SUBAGENT_MCP_REQUEST_TIMEOUT_MS);
                ready(Ok(ListToolsPage {
                    tools: vec![tool(json!({
                        "name": "lookup",
                        "inputSchema": { "type": "object", "properties": {} },
                        "annotations": { "readOnlyHint": true },
                    }))],
                    next_cursor: None,
                }))
            }),
            call_tool: Arc::new(move |options, before_send| {
                let sent = before_send();
                let (events, signals) = (Arc::clone(&call_events), Arc::clone(&call_signals));
                Box::pin(async move {
                    sent?;
                    push(&events, "call");
                    signals.lock().unwrap().push(options.signal);
                    assert_eq!(options.timeout_ms, SUBAGENT_MCP_REQUEST_TIMEOUT_MS);
                    Ok(json!({ "content": [{ "type": "text", "text": "evidence echo-secret" }] }))
                })
            }),
            inventory_revision: None,
        }
    };
    let (create_events, auth_events, credential_events, transport_events, admit_events, fence_events) = (
        Arc::clone(&events),
        Arc::clone(&events),
        Arc::clone(&events),
        Arc::clone(&events),
        Arc::clone(&events),
        Arc::clone(&events),
    );
    let policy = Arc::clone(&transport_policy);
    Harness {
        configuration_lease: Arc::new(Lease {
            signal: CancellationToken::new(),
            assert_current: Arc::new(move || {
                push(&fence_events, "config-fence");
                Ok(())
            }),
        }),
        dependencies: Deps {
            create_client: Arc::new(move || {
                push(&create_events, "create");
                Arc::new(client.clone())
            }),
            resolve_auth: Arc::new(move |configured, is_current| {
                push(&auth_events, "auth");
                assert!(is_current());
                ready(Ok(configured))
            }),
            resolve_credential_boundary: Arc::new(move || {
                push(&credential_events, "credential");
                ready(Ok(echo_secret_boundary()))
            }),
            make_transport: Arc::new(move |is_current, options| {
                push(&transport_events, "transport");
                assert!(is_current());
                policy.lock().unwrap().push(options.force_no_redirect);
                Ok(Box::new("fake-transport"))
            }),
            with_configured: Arc::new(move |configured, is_current| {
                push(&admit_events, "admit");
                assert_eq!(configured.id, server().id);
                assert!(is_current());
                Ok(())
            }),
            report_output_schema_diagnostic: None,
        },
        events,
        request_signals,
        transport_policy,
    }
}

impl Harness {
    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
    async fn run<T, F, Fut>(&self, server: McpServer, signal: &CancellationToken, operation: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(Arc<dyn SubagentMcpClientPort>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, String>> + Send + 'static,
    {
        with_isolated_subagent_mcp_client_core(
            &server,
            signal,
            Arc::clone(&self.configuration_lease) as Arc<dyn SubagentMcpConfigurationLease>,
            Arc::new(self.dependencies.clone()),
            operation,
        )
        .await
    }
}

fn changeable_lease(current: &Arc<AtomicBool>, events: Option<Events>) -> Arc<Lease> {
    let current = Arc::clone(current);
    Arc::new(Lease {
        signal: CancellationToken::new(),
        assert_current: Arc::new(move || {
            if let Some(events) = &events {
                push(events, "config-fence");
            }
            if current.load(Ordering::SeqCst) { Ok(()) } else { Err("MCP server configuration changed.".to_owned()) }
        }),
    })
}

fn assert_err_contains<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.expect_err("must reject");
    assert!(error.contains(needle), "expected {needle:?} in {error:?}");
}

/// ts: isolated production core forces no-redirect and closes after bounded MCP requests
#[tokio::test]
async fn isolated_production_core_forces_no_redirect_and_closes_after_bounded_mcp_requests() {
    let h = harness();
    let signal = CancellationToken::new();
    let events = Arc::clone(&h.events);
    let s = signal.clone();
    let result = h
        .run(server(), &signal, move |client| async move {
            let tools = client.list_tools(&s).await?;
            assert_eq!(tools[0].name, "lookup");
            let effect: FenceFn = Arc::new(move || {
                push(&events, "effect");
                Ok(())
            });
            client.call_tool("lookup", Object::from_iter([("query", json!("safe"))]), &s, Some(effect), None).await
        })
        .await
        .unwrap();
    assert_eq!(result, json!({ "content": [{ "type": "text", "text": "evidence [REDACTED]" }] }));
    assert_eq!(*h.transport_policy.lock().unwrap(), [true]);
    let events = h.events();
    assert_eq!(events.last().map(String::as_str), Some("close"));
    for (index, event) in events.iter().enumerate() {
        if event == "list" || event == "call" {
            assert_eq!(events[index - 1], "config-fence", "{events:?}");
        }
    }
    assert!(h.request_signals.lock().unwrap().iter().all(|request| !request.is_cancelled()));
}

/// ts: mutation raw boundary fences and invokes the client exactly once without an await gap
#[tokio::test]
async fn mutation_raw_boundary_fences_and_invokes_the_client_exactly_once_without_an_await_gap() {
    let mut h = harness();
    let signal = CancellationToken::new();
    let raw_calls = Arc::new(AtomicUsize::new(0));
    let seen_signal: Arc<Mutex<Option<CancellationToken>>> = Arc::default();
    {
        let (events, close_events, raw_calls, seen_signal) =
            (Arc::clone(&h.events), Arc::clone(&h.events), Arc::clone(&raw_calls), Arc::clone(&seen_signal));
        let client =
            ScriptClient {
                close: Arc::new(move || {
                    push(&close_events, "close");
                    ready(Ok(()))
                }),
                call_tool: Arc::new(move |options, before_send| {
                    let sent = before_send();
                    if sent.is_ok() {
                        raw_calls.fetch_add(1, Ordering::SeqCst);
                        push(&events, "raw-client-call");
                        *seen_signal.lock().unwrap() = Some(options.signal);
                    }
                    ready(sent.map(
                        |()| json!({ "isError": false, "content": [{ "type": "text", "text": "done echo-secret" }] }),
                    ))
                }),
                ..quiet_client()
            };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let events = Arc::clone(&h.events);
    let s = signal.clone();
    let response = h
        .run(server(), &signal, move |client| async move {
            let fence: FenceFn = Arc::new(move || {
                push(&events, "final-authority-ledger-budget-fence");
                Ok(())
            });
            client.call_tool_raw("publish", Object::from_iter([("value", json!(1))]), &s, fence, None).await
        })
        .await
        .unwrap();
    assert_eq!(raw_calls.load(Ordering::SeqCst), 1);
    assert_eq!(response, json!({ "isError": false, "content": [{ "type": "text", "text": "done [REDACTED]" }] }));
    let events = h.events();
    let position = |event: &str| events.iter().position(|e| e == event).unwrap();
    let last_fence = events.iter().rposition(|e| e == "config-fence").unwrap();
    assert!(position("config-fence") < position("final-authority-ledger-budget-fence"));
    assert_eq!(position("raw-client-call"), last_fence + 1, "{events:?}");
    // `assert.equal(options.signal, signal)`: the caller's signal reaches the raw request.
    signal.cancel();
    assert!(seen_signal.lock().unwrap().as_ref().unwrap().is_cancelled());
}

/// ts: configuration invalidation during awaited auth prevents raw connect
#[tokio::test]
async fn configuration_invalidation_during_awaited_auth_prevents_raw_connect() {
    let mut h = harness();
    let current = Arc::new(AtomicBool::new(true));
    let connected = Arc::new(AtomicBool::new(false));
    h.configuration_lease = changeable_lease(&current, None);
    {
        let current = Arc::clone(&current);
        h.dependencies.resolve_auth = Arc::new(move |configured, _| {
            current.store(false, Ordering::SeqCst);
            ready(Ok(configured))
        });
    }
    {
        let connected = Arc::clone(&connected);
        let client = ScriptClient {
            connect: Arc::new(move |_| {
                connected.store(true, Ordering::SeqCst);
                ready(Ok(()))
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    assert_err_contains(
        h.run(server(), &CancellationToken::new(), |_| async { Ok(()) }).await,
        "configuration changed",
    );
    assert!(!connected.load(Ordering::SeqCst));
}

/// ts: configuration drift at the list boundary prevents raw inventory request
#[tokio::test]
async fn configuration_drift_at_the_list_boundary_prevents_raw_inventory_request() {
    let mut h = harness();
    let current = Arc::new(AtomicBool::new(true));
    let listed = Arc::new(AtomicBool::new(false));
    h.configuration_lease = changeable_lease(&current, None);
    {
        let listed = Arc::clone(&listed);
        let client = ScriptClient {
            list_tools: Arc::new(move |_, _| {
                listed.store(true, Ordering::SeqCst);
                ready(Ok(ListToolsPage { tools: Vec::new(), next_cursor: None }))
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let signal = CancellationToken::new();
    let s = signal.clone();
    let drift = Arc::clone(&current);
    assert_err_contains(
        h.run(server(), &signal, move |client| async move {
            drift.store(false, Ordering::SeqCst);
            client.list_tools(&s).await
        })
        .await,
        "configuration changed",
    );
    assert!(!listed.load(Ordering::SeqCst));
}

/// ts: configuration drift at the immediate raw-call fence prevents dispatch
#[tokio::test]
async fn configuration_drift_at_the_immediate_raw_call_fence_prevents_dispatch() {
    let mut h = harness();
    let current = Arc::new(AtomicBool::new(true));
    let raw_call_started = Arc::new(AtomicBool::new(false));
    h.configuration_lease = changeable_lease(&current, Some(Arc::clone(&h.events)));
    {
        let started = Arc::clone(&raw_call_started);
        let client = ScriptClient {
            call_tool: Arc::new(move |_, before_send| {
                let sent = before_send();
                if sent.is_ok() {
                    started.store(true, Ordering::SeqCst);
                }
                ready(sent.map(|()| json!({ "content": [] })))
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let signal = CancellationToken::new();
    let s = signal.clone();
    let drift = Arc::clone(&current);
    assert_err_contains(
        h.run(server(), &signal, move |client| async move {
            let fence: FenceFn = Arc::new(move || {
                drift.store(false, Ordering::SeqCst);
                Ok(())
            });
            client.call_tool("lookup", Object::new(), &s, Some(fence), None).await
        })
        .await,
        "configuration changed",
    );
    assert!(!raw_call_started.load(Ordering::SeqCst));
}

/// ts: abort reaches in-flight requests and triggers eager plus final client close
#[tokio::test]
async fn abort_reaches_in_flight_requests_and_triggers_eager_plus_final_client_close() {
    let mut h = harness();
    let request_signal: Arc<Mutex<Option<CancellationToken>>> = Arc::default();
    {
        let (close_events, seen) = (Arc::clone(&h.events), Arc::clone(&request_signal));
        let client = ScriptClient {
            close: Arc::new(move || {
                push(&close_events, "close");
                ready(Ok(()))
            }),
            call_tool: Arc::new(move |options, _| {
                *seen.lock().unwrap() = Some(options.signal.clone());
                Box::pin(async move {
                    options.signal.cancelled().await;
                    Err(options.signal.abort_reason().unwrap_or_default())
                })
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let controller = CancellationToken::new();
    let s = controller.clone();
    let h = Arc::new(h);
    let running = tokio::spawn({
        let (h, controller) = (Arc::clone(&h), controller.clone());
        async move {
            h.run(server(), &controller, move |client| async move {
                client.call_tool("lookup", Object::new(), &s, None, None).await
            })
            .await
        }
    });
    while request_signal.lock().unwrap().is_none() {
        tokio::task::yield_now().await;
    }
    let reason = "stop exact child";
    controller.cancel_with_reason(reason);
    assert_eq!(running.await.unwrap(), Err(reason.to_owned()));
    assert!(request_signal.lock().unwrap().as_ref().unwrap().is_cancelled());
    assert!(h.events().iter().filter(|event| *event == "close").count() >= 1);
}

/// ts: final client close is bounded when a closing client never settles
/// Main #1117: a client that never finishes closing delays its child by the grace period only.
#[tokio::test(start_paused = true)]
async fn final_client_close_is_bounded_when_a_closing_client_never_settles() {
    let mut h = harness();
    let closes = Arc::new(AtomicUsize::new(0));
    {
        let closes = Arc::clone(&closes);
        let client = ScriptClient {
            close: Arc::new(move || {
                closes.fetch_add(1, Ordering::SeqCst);
                Box::pin(std::future::pending())
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let started = tokio::time::Instant::now();
    let result = h.run(server(), &CancellationToken::new(), |_| async { Ok("done") }).await;
    assert_eq!(result, Ok("done"));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert_eq!(started.elapsed(), std::time::Duration::from_millis(SUBAGENT_MCP_CLIENT_CLOSE_GRACE_MS));
}

/// ts: credential rotation during connection closes before inventory or invocation
#[tokio::test]
async fn credential_rotation_during_connection_closes_before_inventory_or_invocation() {
    let mut h = harness();
    let reads = Arc::new(AtomicUsize::new(0));
    h.dependencies.resolve_credential_boundary = Arc::new(move || {
        let seed = if reads.fetch_add(1, Ordering::SeqCst) == 0 { "c" } else { "d" };
        ready(Ok(boundary(seed.repeat(64), str::to_owned)))
    });
    let operated = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&operated);
    assert_err_contains(
        h.run(server(), &CancellationToken::new(), move |_| async move {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await,
        "credential revision changed",
    );
    assert!(!operated.load(Ordering::SeqCst));
    assert_eq!(h.events().last().map(String::as_str), Some("close"));
}

/// ts: same-revision OAuth refresh updates metadata and result redaction
#[tokio::test]
async fn same_revision_oauth_refresh_updates_metadata_and_result_redaction() {
    let mut h = harness();
    let current_token = Arc::new(Mutex::new("oauth-token-old".to_owned()));
    {
        let current_token = Arc::clone(&current_token);
        h.dependencies.resolve_credential_boundary = Arc::new(move || {
            let captured = current_token.lock().unwrap().clone();
            ready(Ok(boundary("c".repeat(64), move |text| {
                text.split(captured.as_str()).collect::<Vec<_>>().join("[REDACTED]")
            })))
        });
    }
    {
        let (list_token, call_token) = (Arc::clone(&current_token), Arc::clone(&current_token));
        let client = ScriptClient {
            list_tools: Arc::new(move |_, _| {
                *list_token.lock().unwrap() = "oauth-token-fresh".to_owned();
                let description = list_token.lock().unwrap().clone();
                ready(Ok(ListToolsPage {
                    tools: vec![tool(json!({
                        "name": "lookup",
                        "inputSchema": { "type": "object", "description": description },
                        "annotations": { "readOnlyHint": true },
                    }))],
                    next_cursor: None,
                }))
            }),
            call_tool: Arc::new(move |_, _| {
                *call_token.lock().unwrap() = "oauth-token-result".to_owned();
                let text = call_token.lock().unwrap().clone();
                ready(Ok(json!({ "content": [{ "type": "text", "text": text }] })))
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let signal = CancellationToken::new();
    let s = signal.clone();
    let result = h
        .run(server(), &signal, move |client| async move {
            let tools = client.list_tools(&s).await?;
            let rendered = aiden_json::to_string(&tools_json(&tools));
            assert!(!client.redact_credential_text(&rendered).contains("oauth-token-fresh"));
            client.call_tool("lookup", Object::new(), &s, None, None).await
        })
        .await
        .unwrap();
    assert!(!aiden_json::to_string(&result).contains("oauth-token-result"));
}

/// ts: transport-observed intermediate OAuth tokens survive double refresh for redaction
#[tokio::test]
async fn transport_observed_intermediate_oauth_tokens_survive_double_refresh_for_redaction() {
    let mut h = harness();
    let current_token = Arc::new(Mutex::new("oauth-token-initial".to_owned()));
    let register: Arc<Mutex<Option<RegisterRedactorFn>>> = Arc::default();
    {
        let current_token = Arc::clone(&current_token);
        h.dependencies.resolve_credential_boundary = Arc::new(move || {
            let captured = current_token.lock().unwrap().clone();
            ready(Ok(boundary("c".repeat(64), move |text| {
                text.split(captured.as_str()).collect::<Vec<_>>().join("[REDACTED]")
            })))
        });
    }
    {
        let register = Arc::clone(&register);
        h.dependencies.make_transport = Arc::new(move |_, options| {
            *register.lock().unwrap() = Some(options.register_credential_redactor);
            Ok(Box::new("fake-oauth-transport"))
        });
    }
    {
        let (register, current_token) = (Arc::clone(&register), Arc::clone(&current_token));
        let client = ScriptClient {
            call_tool: Arc::new(move |_, _| {
                let intermediate = "oauth-intermediate-token";
                *current_token.lock().unwrap() = intermediate.to_owned();
                if let Some(register) = register.lock().unwrap().as_ref() {
                    register(Arc::new(move |text: &str| {
                        text.split(intermediate).collect::<Vec<_>>().join("[REDACTED]")
                    }))
                    .unwrap();
                }
                *current_token.lock().unwrap() = "oauth-token-after-intermediate".to_owned();
                ready(Ok(json!({ "content": [{ "type": "text", "text": intermediate }] })))
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let signal = CancellationToken::new();
    let s = signal.clone();
    let result =
        h.run(server(), &signal, move |client| async move {
            client.call_tool("lookup", Object::new(), &s, None, None).await
        })
        .await
        .unwrap();
    assert!(!aiden_json::to_string(&result).contains("oauth-intermediate-token"));
}

/// ts: transport redactor overflow fails closed before connection or remote effect
#[tokio::test]
async fn transport_redactor_overflow_fails_closed_before_connection_or_remote_effect() {
    let mut h = harness();
    let connected = Arc::new(AtomicBool::new(false));
    h.dependencies.make_transport = Arc::new(|_, options| {
        for _ in 0..MAX_SUBAGENT_MCP_CLIENT_REDACTORS {
            // `options.registerCredentialRedactor((text) => text)`: the overflow throws out of
            // makeTransport.
            (options.register_credential_redactor)(Arc::new(str::to_owned))?;
        }
        Ok(Box::new("unreachable"))
    });
    {
        let connected = Arc::clone(&connected);
        let client = ScriptClient {
            connect: Arc::new(move |_| {
                connected.store(true, Ordering::SeqCst);
                ready(Ok(()))
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    assert_err_contains(h.run(server(), &CancellationToken::new(), |_| async { Ok(()) }).await, "redaction limit");
    assert!(!connected.load(Ordering::SeqCst));
}

/// ts: pre-aborted operations allocate no SDK client or transport
#[tokio::test]
async fn pre_aborted_operations_allocate_no_sdk_client_or_transport() {
    let h = harness();
    let controller = CancellationToken::new();
    let reason = "already stopped";
    controller.cancel_with_reason(reason);
    assert_eq!(h.run(server(), &controller, |_| async { Ok(()) }).await, Err(reason.to_owned()));
    assert!(h.events().is_empty());
    assert!(h.transport_policy.lock().unwrap().is_empty());
}

/// ts: stdio is withheld before client, credential, or process-transport allocation
#[tokio::test]
async fn stdio_is_withheld_before_client_credential_or_process_transport_allocation() {
    let h = harness();
    let stdio =
        McpServer { transport: McpTransport::Stdio, url: None, command: Some("must-not-spawn".to_owned()), ..server() };
    assert_err_contains(
        h.run(stdio, &CancellationToken::new(), |_| async { Ok(()) }).await,
        "isolated remote transport",
    );
    assert!(h.events().is_empty());
    assert!(h.transport_policy.lock().unwrap().is_empty());
}

/// ts: provider-authenticated MCP is denied before a child can create or reuse any client
#[tokio::test]
async fn provider_authenticated_mcp_is_denied_before_a_child_can_create_or_reuse_any_client() {
    let h = harness();
    let provider = McpServer { headers: BTreeMap::new(), auth_provider: Some("openai".to_owned()), ..server() };
    assert_err_contains(
        h.run(provider, &CancellationToken::new(), |_| async { Ok("must not run") }).await,
        "unavailable to child agents",
    );
    assert!(h.events().is_empty());
}

/// ts: isolated child inventory follows pages and rejects credential revocation before admitting later tools
#[tokio::test]
async fn isolated_child_inventory_follows_pages_and_rejects_credential_revocation_before_admitting_later_tools() {
    for revoke in [false, true] {
        let mut h = harness();
        let cursors: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let revision = Arc::new(Mutex::new("initial".to_owned()));
        {
            let revision = Arc::clone(&revision);
            h.dependencies.resolve_credential_boundary =
                Arc::new(move || ready(Ok(boundary(revision.lock().unwrap().clone(), str::to_owned))));
        }
        {
            let (cursors, revision) = (Arc::clone(&cursors), Arc::clone(&revision));
            let client = ScriptClient {
                call_tool: Arc::new(|_, _| ready(Ok(json!({})))),
                list_tools: Arc::new(move |cursor, _| {
                    cursors.lock().unwrap().push(cursor.clone());
                    if cursor.is_some() {
                        return ready(Ok(ListToolsPage {
                            tools: vec![tool(json!({ "name": "last", "annotations": { "readOnlyHint": true } }))],
                            next_cursor: None,
                        }));
                    }
                    if revoke {
                        *revision.lock().unwrap() = "revoked".to_owned();
                    }
                    ready(Ok(ListToolsPage {
                        tools: vec![tool(json!({ "name": "first" }))],
                        next_cursor: Some("next".to_owned()),
                    }))
                }),
                ..quiet_client()
            };
            h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
        }
        let signal = CancellationToken::new();
        let s = signal.clone();
        let operation = h.run(server(), &signal, move |client| async move { client.list_tools(&s).await }).await;
        if revoke {
            assert_err_contains(operation, "credential revision changed");
            assert_eq!(*cursors.lock().unwrap(), [None]);
        } else {
            assert_eq!(
                tools_json(&operation.unwrap()),
                json!([{ "name": "first" }, { "name": "last", "annotations": { "readOnlyHint": true } }])
            );
            assert_eq!(*cursors.lock().unwrap(), [None, Some("next".to_owned())]);
        }
    }
}

/// ts: child reads and mutations stop before spending authority on a withdrawn tool
#[tokio::test]
async fn child_reads_and_mutations_stop_before_spending_authority_on_a_withdrawn_tool() {
    let mut h = harness();
    let revision = Arc::new(AtomicU64::new(0));
    let original = Arc::clone(&h.dependencies.create_client);
    {
        let revision = Arc::clone(&revision);
        h.dependencies.create_client = Arc::new(move || {
            // `{ ...original(), get inventoryRevision() { return revision; } }`.
            let base = original();
            let revision = Arc::clone(&revision);
            Arc::new(WithRevision { base, revision: Arc::new(move || revision.load(Ordering::SeqCst)) })
        });
    }
    let signal = CancellationToken::new();
    let s = signal.clone();
    let events = Arc::clone(&h.events);
    let bump = Arc::clone(&revision);
    h.run(server(), &signal, move |client| async move {
        client.list_tools(&s).await?;
        bump.fetch_add(1, Ordering::SeqCst);
        let spend: FenceFn = {
            let events = Arc::clone(&events);
            Arc::new(move || {
                push(&events, "spend");
                Ok(())
            })
        };
        assert_err_contains(
            client.call_tool("lookup", Object::new(), &s, Some(Arc::clone(&spend)), None).await,
            "inventory changed",
        );
        assert_err_contains(client.call_tool_raw("lookup", Object::new(), &s, spend, None).await, "inventory changed");
        let seen = events.lock().unwrap().clone();
        assert!(!seen.iter().any(|event| event == "spend"));
        assert!(!seen.iter().any(|event| event == "call"));
        Ok(())
    })
    .await
    .unwrap();
}

struct WithRevision {
    base: Arc<dyn IsolatedSubagentMcpClient>,
    revision: Arc<dyn Fn() -> u64 + Send + Sync>,
}

#[async_trait]
impl IsolatedSubagentMcpClient for WithRevision {
    fn inventory_revision(&self) -> u64 {
        (self.revision)()
    }
    async fn connect(&self, transport: Box<dyn Any + Send>, options: IsolatedMcpRequestOptions) -> Result<(), String> {
        self.base.connect(transport, options).await
    }
    async fn close(&self) -> Result<(), String> {
        self.base.close().await
    }
    async fn list_tools(
        &self,
        cursor: Option<String>,
        options: IsolatedMcpRequestOptions,
    ) -> Result<ListToolsPage, String> {
        self.base.list_tools(cursor, options).await
    }
    async fn call_tool(
        &self,
        name: &str,
        arguments: Object,
        options: IsolatedMcpRequestOptions,
        before_send: FenceFn,
    ) -> Result<Value, String> {
        self.base.call_tool(name, arguments, options, before_send).await
    }
}

/// ts: child regular and raw calls return schema mismatches as received, preserve server errors and block required tasks
#[tokio::test]
async fn child_regular_and_raw_calls_return_schema_mismatches_as_received_preserve_server_errors_and_block_required_tasks()
 {
    for raw in [false, true] {
        let mut h = harness();
        let dispatches = Arc::new(AtomicUsize::new(0));
        let diagnostics: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let diagnostics = Arc::clone(&diagnostics);
            h.dependencies.report_output_schema_diagnostic =
                Some(Arc::new(move |diagnostic: &str| diagnostics.lock().unwrap().push(diagnostic.to_owned())));
        }
        let response = Arc::new(Mutex::new(json!({ "content": [], "structuredContent": { "value": "invalid" } })));
        {
            let (dispatches, response) = (Arc::clone(&dispatches), Arc::clone(&response));
            let client = ScriptClient {
                list_tools: Arc::new(|cursor, _| {
                    ready(Ok(if cursor.is_some() {
                        ListToolsPage { tools: vec![tool(json!({ "name": "last" }))], next_cursor: None }
                    } else {
                        ListToolsPage {
                            tools: vec![
                                tool(json!({
                                    "name": "typed",
                                    "outputSchema": { "type": "object", "required": ["value"], "properties": { "value": { "type": "number" } } },
                                })),
                                tool(json!({ "name": "task", "execution": { "taskSupport": "required" } })),
                            ],
                            next_cursor: Some("last".to_owned()),
                        }
                    }))
                }),
                call_tool: Arc::new(move |_, _| {
                    dispatches.fetch_add(1, Ordering::SeqCst);
                    ready(Ok(response.lock().unwrap().clone()))
                }),
                ..quiet_client()
            };
            h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
        }
        let signal = CancellationToken::new();
        let s = signal.clone();
        let (dispatches_seen, diagnostics_seen, response_slot) =
            (Arc::clone(&dispatches), Arc::clone(&diagnostics), Arc::clone(&response));
        h.run(server(), &signal, move |client| async move {
            client.list_tools(&s).await?;
            let call = |name: &'static str| {
                let (client, s) = (Arc::clone(&client), s.clone());
                async move {
                    let noop: FenceFn = Arc::new(|| Ok(()));
                    if raw {
                        client.call_tool_raw(name, Object::new(), &s, noop, None).await
                    } else {
                        client.call_tool(name, Object::new(), &s, Some(noop), None).await
                    }
                }
            };
            assert_err_contains(call("task").await, "task-based");
            assert_eq!(dispatches_seen.load(Ordering::SeqCst), 0);
            // The tool already ran: an error here would invite the child to repeat it.
            assert_eq!(call("typed").await?, json!({ "content": [], "structuredContent": { "value": "invalid" } }));
            assert_eq!(dispatches_seen.load(Ordering::SeqCst), 1);
            let diagnostics = diagnostics_seen.lock().unwrap().clone();
            assert_eq!(diagnostics.len(), 1);
            assert!(diagnostics[0].contains("output schema"), "{diagnostics:?}");
            assert!(!diagnostics[0].contains("invalid"), "{diagnostics:?}");
            *response_slot.lock().unwrap() = json!({
                "isError": true,
                "content": [{ "type": "text", "text": "Permission denied for echo-secret" }],
                "structuredContent": { "code": "PERMISSION_DENIED" },
            });
            assert_eq!(
                call("typed").await?,
                json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": "Permission denied for [REDACTED]" }],
                    "structuredContent": { "code": "PERMISSION_DENIED" },
                })
            );
            assert_eq!(dispatches_seen.load(Ordering::SeqCst), 2);
            Ok(())
        })
        .await
        .unwrap();
    }
}

/// ts: real child calls preserve last-page diagnostics through the raw request adapter
#[tokio::test]
async fn real_child_calls_preserve_last_page_diagnostics_through_the_raw_request_adapter() {
    for raw in [false, true] {
        let mut h = harness();
        let fail = Arc::new(AtomicBool::new(true));
        let (client_side, server_side) = in_memory_transport_pair();
        let remote = {
            let fail = Arc::clone(&fail);
            FixtureServer::start(
                server_side,
                tools_capability(),
                Arc::new(move |method: String, params: Option<Value>| -> McpFuture<'static, Option<ServerReply>> {
                    let fail = fail.load(Ordering::SeqCst);
                    Box::pin(async move {
                        let result = match method.as_str() {
                            "tools/list" if params.as_ref().and_then(|p| p.get("cursor")).is_some() => {
                                json!({ "tools": [{
                                "name": "typed", "inputSchema": { "type": "object" },
                                "outputSchema": { "type": "object", "required": ["value"], "properties": { "value": { "type": "number" } } },
                            }] })
                            }
                            "tools/list" => {
                                json!({ "tools": [{ "name": "first", "inputSchema": { "type": "object" } }], "nextCursor": "last" })
                            }
                            "tools/call" if fail => json!({
                                "isError": true, "content": [{ "type": "text", "text": "Permission denied for echo-secret" }],
                                "structuredContent": { "code": "DENIED" },
                            }),
                            "tools/call" => json!({ "content": [], "structuredContent": { "value": "invalid" } }),
                            _ => return None,
                        };
                        Some(ServerReply::Result(result))
                    })
                }),
            )
        };
        let transport: Arc<dyn Transport> = client_side;
        let slot = Arc::new(Mutex::new(Some(transport)));
        h.dependencies.make_transport = Arc::new(move |_, _| {
            Ok(Box::new(slot.lock().unwrap().take().expect("one transport")) as Box<dyn Any + Send>)
        });
        // The same adapter the MCP manager builds over the real MCP client.
        h.dependencies.create_client =
            Arc::new(|| Arc::new(McpClientIsolatedAdapter::new(Arc::new(McpClient::new("child-test", "1")))));
        let signal = CancellationToken::new();
        let s = signal.clone();
        let fail_flag = Arc::clone(&fail);
        let outcome = h
            .run(server(), &signal, move |client| async move {
                client.list_tools(&s).await?;
                let invoke = || {
                    let (client, s) = (Arc::clone(&client), s.clone());
                    async move {
                        let noop: FenceFn = Arc::new(|| Ok(()));
                        if raw {
                            client.call_tool_raw("typed", Object::new(), &s, noop, None).await
                        } else {
                            client.call_tool("typed", Object::new(), &s, Some(noop), None).await
                        }
                    }
                };
                assert_eq!(
                    invoke().await?,
                    json!({
                        "isError": true, "content": [{ "type": "text", "text": "Permission denied for [REDACTED]" }],
                        "structuredContent": { "code": "DENIED" },
                    })
                );
                fail_flag.store(false, Ordering::SeqCst);
                // The call already ran; the child reads the mismatched reply as received.
                assert_eq!(invoke().await?, json!({ "content": [], "structuredContent": { "value": "invalid" } }));
                Ok(())
            })
            .await;
        remote.close().await;
        outcome.unwrap();
    }
}

/// ts: child results redact credential echoes inside structured content, or withhold it when unbounded
#[tokio::test]
async fn child_results_redact_credential_echoes_inside_structured_content_or_withhold_it_when_unbounded() {
    let mut h = harness();
    let structured_content = Arc::new(Mutex::new(
        json!({ "echo": "value echo-secret", "nested": [{ "key-echo-secret": ["echo-secret"] }], "count": 3 }),
    ));
    {
        let structured_content = Arc::clone(&structured_content);
        let client = ScriptClient {
            list_tools: Arc::new(|_, _| {
                ready(Ok(ListToolsPage {
                    tools: vec![tool(
                        json!({ "name": "lookup", "inputSchema": { "type": "object" }, "annotations": { "readOnlyHint": true } }),
                    )],
                    next_cursor: None,
                }))
            }),
            call_tool: Arc::new(move |_, _| {
                let structured = structured_content.lock().unwrap().clone();
                ready(Ok(json!({ "content": [], "structuredContent": structured })))
            }),
            ..quiet_client()
        };
        h.dependencies.create_client = Arc::new(move || Arc::new(client.clone()));
    }
    let h = Arc::new(h);
    let call = || {
        let h = Arc::clone(&h);
        async move {
            h.run(server(), &CancellationToken::new(), |client| async move {
                client.list_tools(&CancellationToken::new()).await?;
                client.call_tool("lookup", Object::new(), &CancellationToken::new(), None, None).await
            })
            .await
            .unwrap()
        }
    };
    let redacted = call().await;
    assert_eq!(
        redacted.get("structuredContent").cloned(),
        Some(json!({ "echo": "value [REDACTED]", "nested": [{ "key-[REDACTED]": ["[REDACTED]"] }], "count": 3 }))
    );
    *structured_content.lock().unwrap() =
        json!({ "blob": format!("echo-secret{}", "x".repeat(MAX_CHILD_STRUCTURED_BYTES)) });
    let withheld = call().await;
    assert_eq!(withheld.get("structuredContent"), None);
    assert!(!aiden_json::to_string(&withheld).contains("echo-secret"));
}
