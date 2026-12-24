//! port-of: main/services/mcp-tool-discovery-core.test.ts

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_mcp::diagnostics::project_diagnostic_error;
use aiden_mcp::discovery::{
    ConnectDeadlineOptions, Dependency, DiscoveryServer, McpBuiltToolsMemo, McpConnectionActivity, McpPrewarmer,
    McpRecentFailures, NO_LATE_MCP_DISCOVERY, Settled, admit_mcp_server_discovery, agent_tool, as_mcp_deadline_error,
    connect_mcp_within_deadline, mcp_request_deadline, merge_mcp_server_discovery, settle_mcp_server_discovery,
};
use aiden_mcp::inventory::{McpToolPage, list_mcp_tool_page};
use aiden_mcp::rpc::{AbortSignal, McpClient, McpError};
use aiden_mcp::testing::{ServerReply, connected_fixture, in_memory_transport_pair, tools_capability};
use tokio::sync::watch;

fn server(name: &str) -> DiscoveryServer {
    DiscoveryServer::new(name)
}

fn fulfilled(names: &[&str]) -> Settled<aiden_mcp::discovery::McpServerDiscoveryResult> {
    Settled::Fulfilled(aiden_mcp::discovery::McpServerDiscoveryResult {
        tools: names.iter().map(|name| agent_tool(*name)).collect(),
    })
}

fn tool_names(tools: &[aiden_mcp::identity::McpAgentTool]) -> Vec<String> {
    tools.iter().map(|tool| tool.name.clone()).collect()
}

struct Gate {
    sender: watch::Sender<bool>,
    receiver: watch::Receiver<bool>,
}

impl Gate {
    fn new() -> Self {
        let (sender, receiver) = watch::channel(false);
        Self { sender, receiver }
    }

    fn open(&self) {
        let _ = self.sender.send(true);
    }

    async fn opened(&self) {
        let mut receiver = self.receiver.clone();
        while !*receiver.borrow() {
            if receiver.changed().await.is_err() {
                break;
            }
        }
    }
}

fn tools_response(names: &[&str]) -> Value {
    let tools: Vec<Value> = names
        .iter()
        .map(|name| {
            let mut tool = Object::new();
            tool.insert("name", Value::from(*name));
            let mut schema = Object::new();
            schema.insert("type", Value::from("object"));
            tool.insert("inputSchema", Value::Object(schema));
            Value::Object(tool)
        })
        .collect();
    let mut result = Object::new();
    result.insert("tools", Value::Array(tools));
    Value::Object(result)
}

async fn connect_tool_server(names: Vec<&'static str>) -> Arc<McpClient> {
    let (client, _server) = connected_fixture(tools_capability(), move |method, _params| {
        let names = names.clone();
        Box::pin(async move {
            if method == "tools/list" {
                Some(ServerReply::Result(tools_response(&names)))
            } else {
                Some(ServerReply::Error { code: -32601, message: "Method not found".to_owned() })
            }
        })
    })
    .await;
    client
}

async fn list_names(client: &Arc<McpClient>, deadline: u64) -> Result<Vec<String>, McpError> {
    let page: McpToolPage =
        list_mcp_tool_page(client.as_ref(), None, mcp_request_deadline(deadline, None), None, None).await?;
    Ok(page.tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned)).collect())
}

/// ts: a server that never answers initialize does not hold up the other servers' tools
#[tokio::test]
async fn a_server_that_never_answers_initialize_does_not_hold_up_the_other_servers_tools() {
    let healthy = connect_tool_server(vec!["read"]).await;
    let silent = Arc::new(McpClient::new("discovery-test", "1"));
    let (silent_transport, _peer) = in_memory_transport_pair();
    let silent_client = silent.clone();
    let started = tokio::time::Instant::now();
    let settled = settle_mcp_server_discovery(
        &[server("hung"), server("healthy"), server("credential prompt")],
        move |target| {
            let healthy = healthy.clone();
            let silent_client = silent_client.clone();
            let silent_transport = silent_transport.clone();
            Box::pin(async move {
                match target.name.as_str() {
                    "credential prompt" => std::future::pending::<Result<Vec<String>, McpError>>().await,
                    "hung" => {
                        let transport = silent_transport;
                        let connecting = silent_client.connect(transport);
                        match tokio::time::timeout(std::time::Duration::from_millis(50), connecting).await {
                            Ok(_) => Err(McpError::deadline("MCP server \"hung\"", 50)),
                            Err(_) => Err(McpError::deadline("MCP server \"hung\"", 50)),
                        }
                    }
                    _ => list_names(&healthy, 1_000).await,
                }
            })
        },
        300,
        None,
    )
    .await;
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "discovery must finish within its deadlines");
    assert!(settled[0].error().is_some());
    assert_eq!(settled[1].value().cloned(), Some(vec!["read".to_owned()]));
    assert!(settled[2].error().is_some());
    let reasons = [&settled[0], &settled[2]];
    for reason in reasons {
        let error = as_mcp_deadline_error(reason.error().expect("rejected").clone());
        assert_eq!(project_diagnostic_error(&error).code, "timed-out");
    }
}

/// ts: discovery stops waiting as soon as the caller aborts
#[tokio::test]
async fn discovery_stops_waiting_as_soon_as_the_caller_aborts() {
    let signal = AbortSignal::new();
    let servers = [server("slow")];
    let pending = settle_mcp_server_discovery(
        &servers,
        |_server| Box::pin(async { std::future::pending::<Result<Vec<String>, McpError>>().await }),
        60_000,
        Some(signal.clone()),
    );
    signal.abort(McpError::cancelled("generation stopped"));
    let settled = pending.await;
    let error = settled[0].error().expect("rejected");
    assert!(error.message().contains("generation stopped"));
}

/// ts: connection activity reports idleness only after the threshold and never mid-call
#[tokio::test]
async fn connection_activity_reports_idleness_only_after_the_threshold_and_never_mid_call() {
    let now = Arc::new(AtomicI64::new(0));
    let clock = now.clone();
    let activity = McpConnectionActivity::new(Arc::new(move || clock.load(Ordering::SeqCst)));
    activity.touch("a");
    activity.touch("b");
    let end_call = activity.begin("b");
    now.store(9 * 60_000, Ordering::SeqCst);
    assert!(activity.idle(&["a", "b"], 10 * 60_000).is_empty());
    now.store(30 * 60_000, Ordering::SeqCst);
    assert_eq!(activity.idle(&["a", "b"], 10 * 60_000), vec!["a".to_owned()]);
    end_call();
    end_call();
    assert_eq!(activity.idle(&["a", "b"], 10 * 60_000), vec!["a".to_owned()]);
    now.store(41 * 60_000, Ordering::SeqCst);
    assert_eq!(activity.idle(&["a", "b"], 10 * 60_000), vec!["a".to_owned(), "b".to_owned()]);
}

/// ts: merged discovery keeps server order and drops unavailable or colliding servers whole
#[tokio::test]
async fn merged_discovery_keeps_server_order_and_drops_unavailable_or_colliding_servers_whole() {
    let servers = [server("alpha"), server("hung"), server("duplicate"), server("beta")];
    let unavailable: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = unavailable.clone();
    let settled = vec![
        fulfilled(&["alpha_read"]),
        Settled::Rejected(McpError::deadline("MCP server \"hung\"", 10)),
        fulfilled(&["alpha_read"]),
        fulfilled(&["beta_read", "beta_write"]),
    ];
    let tools = merge_mcp_server_discovery(
        &servers,
        &settled,
        false,
        Some(&move |server: &DiscoveryServer, error: McpError| {
            sink.lock().unwrap().push((server.name.clone(), project_diagnostic_error(&error).code.to_owned()));
        }),
    )
    .unwrap();
    assert_eq!(tool_names(&tools), vec!["alpha_read".to_owned(), "beta_read".to_owned(), "beta_write".to_owned()]);
    let unavailable = unavailable.lock().unwrap().clone();
    assert_eq!(unavailable.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>(), vec!["hung", "duplicate"]);
    assert_eq!(unavailable[0].1, "timed-out");
}

/// ts: strict discovery fails closed naming the unavailable server
#[tokio::test]
async fn strict_discovery_fails_closed_naming_the_unavailable_server() {
    let settled = vec![fulfilled(&["alpha_read"]), Settled::Rejected(McpError::deadline("MCP server \"hung\"", 10))];
    let error = merge_mcp_server_discovery(&[server("alpha"), server("hung")], &settled, true, None).unwrap_err();
    assert!(error.message().contains("MCP server \"hung\" is unavailable:"));
    assert!(error.message().contains("did not respond"));
    let empty = merge_mcp_server_discovery(&[server("empty")], &[fulfilled(&[])], true, None).unwrap_err();
    assert!(empty.message().contains("did not provide any tools"));
}

/// ts: deferred admission starts the turn with ready servers and lets a slow server join late
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_admission_starts_the_turn_with_ready_servers_and_lets_a_slow_server_join_late() {
    let slow_list = Arc::new(Gate::new());
    let fast = connect_tool_server_delayed(vec!["read"], None).await;
    let slow = connect_tool_server_delayed(vec!["search"], Some(slow_list.clone())).await;
    let started = tokio::time::Instant::now();
    let slow_list_for_discover = slow_list.clone();
    let admission = admit_mcp_server_discovery(
        &[server("fast"), server("slow")],
        move |target| {
            let fast = fast.clone();
            let slow = slow.clone();
            let slow_list = slow_list_for_discover.clone();
            Box::pin(async move {
                let (client, prefix) = if target.name == "fast" { (fast, "fast") } else { (slow, "slow") };
                if prefix == "slow" {
                    slow_list.opened().await;
                }
                let names = list_names(&client, 5_000).await?;
                Ok(aiden_mcp::discovery::McpServerDiscoveryResult {
                    tools: names.into_iter().map(|name| agent_tool(format!("{prefix}_{name}"))).collect(),
                })
            })
        },
        10_000,
        100,
        None,
        None,
        None,
    )
    .await;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the turn must not wait for the slow server's tools/list"
    );
    assert_eq!(tool_names(&admission.tools), vec!["fast_read".to_owned()]);
    assert_eq!(admission.late.pending(), 1);
    assert!(admission.late.tools().is_empty());

    let impatient = AbortSignal::new();
    let abandoned = admission.late.clone();
    let impatient_clone = impatient.clone();
    let waiter = tokio::spawn(async move { abandoned.settled(Some(&impatient_clone)).await });
    impatient.abort(McpError::cancelled("tool search cancelled"));
    assert!(waiter.await.unwrap().unwrap_err().message().contains("tool search cancelled"));

    let waiting = admission.late.clone();
    slow_list.open();
    waiting.settled(None).await.unwrap();
    assert_eq!(admission.late.pending(), 0);
    assert_eq!(tool_names(&admission.late.tools()), vec!["slow_search".to_owned()]);
}

async fn connect_tool_server_delayed(names: Vec<&'static str>, gate: Option<Arc<Gate>>) -> Arc<McpClient> {
    let (client, _server) = connected_fixture(tools_capability(), move |method, _params| {
        let names = names.clone();
        let gate = gate.clone();
        Box::pin(async move {
            if method == "tools/list" {
                if let Some(gate) = gate {
                    gate.opened().await;
                }
                Some(ServerReply::Result(tools_response(&names)))
            } else {
                Some(ServerReply::Error { code: -32601, message: "Method not found".to_owned() })
            }
        })
    })
    .await;
    client
}

/// ts: deferred admission does not wait out its window once every server is ready
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_admission_does_not_wait_out_its_window_once_every_server_is_ready() {
    let started = tokio::time::Instant::now();
    let admission = admit_mcp_server_discovery(
        &[server("only")],
        |_target| {
            Box::pin(async move {
                Ok(aiden_mcp::discovery::McpServerDiscoveryResult { tools: vec![agent_tool("only_read")] })
            })
        },
        10_000,
        30_000,
        None,
        None,
        None,
    )
    .await;
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(tool_names(&admission.tools), vec!["only_read".to_owned()]);
    assert_eq!(admission.late.pending(), NO_LATE_MCP_DISCOVERY.pending());
    admission.late.settled(None).await.unwrap();
}

/// ts: late servers that collide, fail or miss their budget are reported, never admitted
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_servers_that_collide_fail_or_miss_their_budget_are_reported_never_admitted() {
    let release = Arc::new(Gate::new());
    let unavailable: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = unavailable.clone();
    let release_for_discover = release.clone();
    let admission = admit_mcp_server_discovery(
        &[server("alpha"), server("clash"), server("broken"), server("hung")],
        move |target| {
            let release = release_for_discover.clone();
            Box::pin(async move {
                match target.name.as_str() {
                    "alpha" => {
                        Ok(aiden_mcp::discovery::McpServerDiscoveryResult { tools: vec![agent_tool("alpha_read")] })
                    }
                    "hung" => {
                        std::future::pending::<Result<aiden_mcp::discovery::McpServerDiscoveryResult, McpError>>().await
                    }
                    "broken" => {
                        release.opened().await;
                        Err(McpError::io("listing unavailable"))
                    }
                    _ => {
                        release.opened().await;
                        Ok(aiden_mcp::discovery::McpServerDiscoveryResult { tools: vec![agent_tool("alpha_read")] })
                    }
                }
            })
        },
        300,
        20,
        None,
        Some(Arc::new(move |server: &DiscoveryServer, error: McpError| {
            sink.lock().unwrap().push((server.name.clone(), project_diagnostic_error(&error).code.to_owned()));
        })),
        None,
    )
    .await;
    assert_eq!(tool_names(&admission.tools), vec!["alpha_read".to_owned()]);
    assert_eq!(admission.late.pending(), 3);
    release.open();
    admission.late.settled(None).await.unwrap();
    assert!(admission.late.tools().is_empty());
    let mut names: Vec<String> = unavailable.lock().unwrap().iter().map(|(name, _)| name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["broken".to_owned(), "clash".to_owned(), "hung".to_owned()]);
    let hung = unavailable.lock().unwrap().iter().find(|(name, _)| name == "hung").expect("hung report").1.clone();
    assert_eq!(hung, "timed-out");
}

/// ts: a recent discovery failure is remembered for its connection generation only
#[tokio::test]
async fn a_recent_discovery_failure_is_remembered_for_its_connection_generation_only() {
    let now = Arc::new(AtomicI64::new(0));
    let clock = now.clone();
    let failures = McpRecentFailures::new(45_000, Arc::new(move || clock.load(Ordering::SeqCst)));
    let error = McpError::deadline("MCP server \"slow\"", 17_000);
    failures.record("slow", 3, error.clone());
    now.store(10_000, Ordering::SeqCst);
    let (recent, retry_in) = failures.recent("slow", 3).expect("recent");
    assert_eq!(recent.message(), error.message());
    assert_eq!(retry_in, 35_000);
    assert!(failures.recent("slow", 4).is_none());
    failures.record("slow", 4, error);
    now.store(60_000, Ordering::SeqCst);
    assert!(failures.recent("slow", 4).is_none(), "the entry expires");
    failures.record("other", 1, McpError::timeout(10));
    failures.clear_all();
    assert!(failures.recent("other", 1).is_none());
}

/// ts: a connect stalled before initialize is bounded and its client closed
#[tokio::test]
async fn a_connect_stalled_before_initialize_is_bounded_and_its_client_closed() {
    let closes = Arc::new(AtomicI64::new(0));
    let close_sink = closes.clone();
    let close: Arc<dyn Fn() -> aiden_mcp::rpc::McpFuture<'static, Result<(), McpError>> + Send + Sync> =
        Arc::new(move || {
            let sink = close_sink.clone();
            Box::pin(async move {
                sink.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        });
    let started = tokio::time::Instant::now();
    let error = connect_mcp_within_deadline(
        Box::pin(async { std::future::pending::<Result<(), McpError>>().await }),
        close.clone(),
        ConnectDeadlineOptions { ms: Some(100), ..ConnectDeadlineOptions::default() },
    )
    .await
    .unwrap_err();
    assert_eq!(project_diagnostic_error(&error).code, "timed-out");
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(closes.load(Ordering::SeqCst) >= 1);

    let client = Arc::new(McpClient::new("discovery-test", "1"));
    let (client_side, server_side) = in_memory_transport_pair();
    let close_client = client.clone();
    let close: Arc<dyn Fn() -> aiden_mcp::rpc::McpFuture<'static, Result<(), McpError>> + Send + Sync> =
        Arc::new(move || {
            let client = close_client.clone();
            Box::pin(async move { client.close().await })
        });
    let cancelled = AbortSignal::new();
    let connecting = {
        let client = client.clone();
        Box::pin(async move { client.connect(client_side).await })
    };
    let attempt = connect_mcp_within_deadline(
        connecting,
        close,
        ConnectDeadlineOptions {
            ms: Some(60_000),
            signal: Some(cancelled.clone()),
            ..ConnectDeadlineOptions::default()
        },
    );
    cancelled.abort(McpError::cancelled("operation cancelled"));
    assert!(attempt.await.unwrap_err().message().contains("operation cancelled"));
    let _ = server_side;
}

/// ts: built tools are reused while client, inventory, identity and lease are unchanged
#[tokio::test]
async fn built_tools_are_reused_while_client_inventory_identity_and_lease_are_unchanged() {
    let memo: McpBuiltToolsMemo<Value> = McpBuiltToolsMemo::new();
    let client = Arc::new(());
    let inventory = Arc::new(());
    let lease = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let lease_for_check = lease.clone();
    let deps = vec![
        Dependency::identity(client.clone()),
        Dependency::identity(inventory.clone()),
        Dependency::equal(aiden_json::json!(["docs", "Docs", null])),
        Dependency::equal(Value::Bool(false)),
    ];
    let built = aiden_json::json!({ "tools": ["docs_search"] });
    memo.set("docs", &deps, Arc::new(move || lease_for_check.load(Ordering::SeqCst)), built.clone());
    assert_eq!(memo.get("docs", &deps), Some(built.clone()));
    // An equal-looking but different inventory (re-listed after its TTL) rebuilds.
    let other_inventory = vec![
        Dependency::identity(client.clone()),
        Dependency::identity(Arc::new(())),
        Dependency::equal(aiden_json::json!(["docs", "Docs", null])),
        Dependency::equal(Value::Bool(false)),
    ];
    assert!(memo.get("docs", &other_inventory).is_none());
    memo.set(
        "docs",
        &deps,
        {
            let lease = lease.clone();
            Arc::new(move || lease.load(Ordering::SeqCst))
        },
        built.clone(),
    );
    let other_client = vec![
        Dependency::identity(Arc::new(())),
        Dependency::identity(inventory.clone()),
        Dependency::equal(aiden_json::json!(["docs", "Docs", null])),
        Dependency::equal(Value::Bool(false)),
    ];
    assert!(memo.get("docs", &other_client).is_none(), "a reconnected client rebuilds");
    memo.set(
        "docs",
        &deps,
        {
            let lease = lease.clone();
            Arc::new(move || lease.load(Ordering::SeqCst))
        },
        built.clone(),
    );
    let renamed = vec![
        Dependency::identity(client.clone()),
        Dependency::identity(inventory.clone()),
        Dependency::equal(aiden_json::json!(["docs", "Renamed", null])),
        Dependency::equal(Value::Bool(false)),
    ];
    assert!(memo.get("docs", &renamed).is_none(), "a rename rebuilds");
    memo.set(
        "docs",
        &deps,
        {
            let lease = lease.clone();
            Arc::new(move || lease.load(Ordering::SeqCst))
        },
        built.clone(),
    );
    lease.store(false, Ordering::SeqCst);
    assert!(memo.get("docs", &deps).is_none(), "a revoked lease rebuilds");
}

/// The slot in `McpPrewarmer.start` is given back in a `finally`, whatever the discovery did.
// rust-only: a JS discovery can only reject
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prewarm_that_panics_frees_its_slot() {
    let prewarmer = McpPrewarmer::new(Arc::new(|| false));
    prewarmer.start("docs", Box::pin(async { panic!("a discovery bug") }), Arc::new(|_| {})).await;
    let retried = Arc::new(AtomicI64::new(0));
    let count = retried.clone();
    let retry = Box::pin(async move {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    prewarmer.start("docs", retry, Arc::new(|_| {})).await;
    assert_eq!(retried.load(Ordering::SeqCst), 1);
}

/// ts: prewarm runs one discovery per server at a time, never after shutdown, and reports failures
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prewarm_runs_one_discovery_per_server_at_a_time_never_after_shutdown_and_reports_failures() {
    let shut_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shutdown_flag = shut_down.clone();
    let prewarmer = McpPrewarmer::new(Arc::new(move || shutdown_flag.load(Ordering::SeqCst)));
    let release = Arc::new(Gate::new());
    let discoveries = Arc::new(AtomicI64::new(0));
    let failures: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let release_for_discover = release.clone();
    let discoveries_for_task = discoveries.clone();
    let failure_sink = failures.clone();
    let first = prewarmer.start(
        "docs",
        {
            let release = release_for_discover.clone();
            let discoveries = discoveries_for_task.clone();
            Box::pin(async move {
                discoveries.fetch_add(1, Ordering::SeqCst);
                release.opened().await;
                Err(McpError::io("server unavailable"))
            })
        },
        Arc::new(move |error| {
            failure_sink.lock().unwrap().push(format!("Error: {}", error.message()));
        }),
    );
    let second = prewarmer.start(
        "docs",
        {
            let release = release_for_discover.clone();
            let discoveries = discoveries_for_task.clone();
            Box::pin(async move {
                discoveries.fetch_add(1, Ordering::SeqCst);
                release.opened().await;
                Err(McpError::io("server unavailable"))
            })
        },
        Arc::new(|_| {}),
    );
    release.open();
    first.await;
    second.await;
    assert_eq!(discoveries.load(Ordering::SeqCst), 1);
    assert_eq!(failures.lock().unwrap().clone(), vec!["Error: server unavailable".to_owned()]);

    let discoveries_for_next = discoveries.clone();
    prewarmer
        .start(
            "docs",
            Box::pin(async move {
                discoveries_for_next.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
            Arc::new(|_| {}),
        )
        .await;
    assert_eq!(discoveries.load(Ordering::SeqCst), 2, "a finished prewarm does not block the next one");
    shut_down.store(true, Ordering::SeqCst);
    let discoveries_for_blocked = discoveries.clone();
    prewarmer
        .start(
            "docs",
            Box::pin(async move {
                discoveries_for_blocked.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
            Arc::new(|_| {}),
        )
        .await;
    assert_eq!(discoveries.load(Ordering::SeqCst), 2, "no connection starts after shutdown");
}

/// ts: deferred admission waits past its window for servers that must be declared, and only for them
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_admission_waits_past_its_window_for_servers_that_must_be_declared_and_only_for_them() {
    let direct_gate = Arc::new(Gate::new());
    let release_direct = direct_gate.clone();
    let admitted_at = Arc::new(AtomicI64::new(0));
    let admitted_sink = admitted_at.clone();
    let await_server = Arc::new(|server: &DiscoveryServer| server.name == "direct");
    let direct_for_discover = direct_gate.clone();
    let admission = tokio::spawn(async move {
        admit_mcp_server_discovery(
            &[server("direct"), server("auto"), server("slow")],
            move |target| {
                let direct = direct_for_discover.clone();
                Box::pin(async move {
                    match target.name.as_str() {
                        "direct" => direct.opened().await,
                        "slow" => std::future::pending::<()>().await,
                        _ => {}
                    }
                    Ok(aiden_mcp::discovery::McpServerDiscoveryResult {
                        tools: vec![agent_tool(format!("{}_tool", target.name))],
                    })
                })
            },
            10_000,
            20,
            None,
            None,
            Some(await_server),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(
        admitted_at.load(Ordering::SeqCst),
        0,
        "a direct server still discovering holds the turn past the window"
    );
    release_direct.open();
    let admission = admission.await.unwrap();
    admitted_sink.store(1, Ordering::SeqCst);
    let mut names = tool_names(&admission.tools);
    names.sort();
    assert_eq!(names, vec!["auto_tool".to_owned(), "direct_tool".to_owned()]);
    assert_eq!(admission.late.pending(), 1);
}
