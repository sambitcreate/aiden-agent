//! port-of: main/services/mcp-status.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use aiden_json::Value;
use aiden_mcp::status::{GenerationBoundConnectionAttempts, inspect_initialized_mcp_status};
use aiden_mcp::testing::{ServerReply, connected_fixture};
use tokio::sync::Notify;

#[derive(Clone)]
struct Gate {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    released: Arc<AtomicBool>,
}

impl Gate {
    fn new() -> Self {
        Self {
            entered: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            released: Arc::new(AtomicBool::new(false)),
        }
    }

    fn open(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.release.notify_waiters();
    }

    async fn wait(&self) {
        while !self.released.load(Ordering::SeqCst) {
            self.release.notified().await;
        }
    }
}

fn tool(name: &str) -> Value {
    aiden_json::json!({ "name": name, "inputSchema": { "type": "object" } })
}

fn tools_list(tools: Vec<Value>, next_cursor: Option<&str>) -> Value {
    let mut result = aiden_json::json!({ "tools": tools });
    if let Some(next_cursor) = next_cursor
        && let Value::Object(object) = &mut result
    {
        object.insert("nextCursor", Value::from(next_cursor));
    }
    result
}

/// ts: initialized capability extensions survive successful tool discovery without aliasing client state
#[tokio::test]
async fn initialized_capability_extensions_survive_successful_tool_discovery_without_aliasing_client_state() {
    let capabilities = aiden_json::json!({
        "tools": { "listChanged": true },
        "resources": { "subscribe": false },
        "extensions": { "vendor/feature": { "nested": { "version": 2 } } },
    });
    let requests = Arc::new(AtomicI64::new(0));
    let counter = requests.clone();
    let (client, _server) = connected_fixture(capabilities.clone(), move |method, _params| {
        let counter = counter.clone();
        Box::pin(async move {
            assert_eq!(method, "tools/list");
            counter.fetch_add(1, Ordering::SeqCst);
            Some(ServerReply::Result(tools_list(vec![tool("read")], None)))
        })
    })
    .await;
    let status = inspect_initialized_mcp_status(client.as_ref(), Arc::new(|| true)).await.unwrap();
    assert_eq!(status.connected, true);
    assert_eq!(status.tools, vec!["read".to_owned()]);
    assert_eq!(status.tool_count, 1);
    assert_eq!(status.server_capabilities, Some(capabilities.clone()));
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let mut changed = capabilities.clone();
    if let Value::Object(object) = &mut changed
        && let Some(Value::Object(extensions)) = object.get_mut("extensions")
    {
        extensions.insert("vendor/feature", aiden_json::json!({ "changed": true }));
    }
    client.set_server_capabilities(Some(changed));
    assert_eq!(status.server_capabilities, Some(capabilities));
}

/// ts: tool discovery failure retains this initialized server's advertised capabilities
#[tokio::test]
async fn tool_discovery_failure_retains_this_initialized_servers_advertised_capabilities() {
    let capabilities = aiden_json::json!({
        "tools": {},
        "extensions": { "vendor/feature": { "enabled": true } },
        "experimental": { "custom": {} },
    });
    let (client, _server) = connected_fixture(capabilities.clone(), |_method, _params| {
        Box::pin(
            async move { Some(ServerReply::Error { code: -32603, message: "tool discovery unavailable".to_owned() }) },
        )
    })
    .await;
    let status = inspect_initialized_mcp_status(client.as_ref(), Arc::new(|| true)).await.unwrap();
    assert_eq!(status.connected, false);
    assert!(status.tools.is_empty());
    assert_eq!(status.tool_count, 0);
    assert!(status.error.as_deref().unwrap_or_default().contains("tool discovery unavailable"));
    assert_eq!(status.server_capabilities, Some(capabilities));
}

/// ts: resources-only and empty-capability servers do not receive unsupported tools/list
#[tokio::test]
async fn resources_only_and_empty_capability_servers_do_not_receive_unsupported_tools_list() {
    for capabilities in
        [aiden_json::json!({ "resources": { "listChanged": true }, "prompts": {} }), aiden_json::json!({})]
    {
        let requests = Arc::new(AtomicI64::new(0));
        let counter = requests.clone();
        let (client, _server) = connected_fixture(capabilities.clone(), move |_method, _params| {
            let counter = counter.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                None
            })
        })
        .await;
        let status = inspect_initialized_mcp_status(client.as_ref(), Arc::new(|| true)).await.unwrap();
        assert_eq!(status.connected, true);
        assert_eq!(status.tool_count, 0);
        assert!(status.tools.is_empty());
        assert_eq!(status.server_capabilities, Some(capabilities));
        assert_eq!(requests.load(Ordering::SeqCst), 0);
    }
}

/// ts: separate status clients never reuse capabilities from another server
#[tokio::test]
async fn separate_status_clients_never_reuse_capabilities_from_another_server() {
    let (first, _first_server) = connected_fixture(
        aiden_json::json!({ "tools": {}, "extensions": { "first/private": {} } }),
        |_method, _params| {
            Box::pin(async move { Some(ServerReply::Error { code: -32603, message: "private".to_owned() }) })
        },
    )
    .await;
    let (second, _second_server) =
        connected_fixture(aiden_json::json!({}), |_method, _params| Box::pin(async { None })).await;
    let first_status = inspect_initialized_mcp_status(first.as_ref(), Arc::new(|| true)).await.unwrap();
    assert!(first_status.server_capabilities.unwrap().get("extensions").is_some());
    let second_status = inspect_initialized_mcp_status(second.as_ref(), Arc::new(|| true)).await.unwrap();
    assert_eq!(second_status.server_capabilities, Some(aiden_json::json!({})));
}

/// ts: revocation during successful or failed discovery never returns stale metadata
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revocation_during_successful_or_failed_discovery_never_returns_stale_metadata() {
    for fails in [false, true] {
        let gate = Gate::new();
        let gate_for_responder = gate.clone();
        let current = Arc::new(AtomicBool::new(true));
        let (client, _server) = connected_fixture(
            aiden_json::json!({ "tools": {}, "extensions": { "private/stale": {} } }),
            move |_method, _params| {
                let gate = gate_for_responder.clone();
                Box::pin(async move {
                    gate.entered.notify_one();
                    gate.wait().await;
                    if fails {
                        Some(ServerReply::Error { code: -32603, message: "discovery failure".to_owned() })
                    } else {
                        Some(ServerReply::Result(tools_list(Vec::new(), None)))
                    }
                })
            },
        )
        .await;
        let current_for_check = current.clone();
        let status_client = client.clone();
        let pending = tokio::spawn(async move {
            inspect_initialized_mcp_status(
                status_client.as_ref(),
                Arc::new(move || current_for_check.load(Ordering::SeqCst)),
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), gate.entered.notified())
            .await
            .expect("status discovery started");
        current.store(false, Ordering::SeqCst);
        gate.open();
        let error = pending.await.unwrap().unwrap_err();
        assert!(error.message().contains("superseded"), "{}", error.message());
    }
}

/// ts: generation-bound status disconnect rejects stale capabilities and permits a clean replacement
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generation_bound_status_disconnect_rejects_stale_capabilities_and_permits_a_clean_replacement() {
    let attempts: Arc<GenerationBoundConnectionAttempts<Value>> = Arc::new(GenerationBoundConnectionAttempts::new());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let released = Arc::new(AtomicBool::new(false));
    let closes = Arc::new(AtomicI64::new(0));
    let entered_for_use = entered.clone();
    let release_for_use = release.clone();
    let released_for_use = released.clone();
    let (fixture_client, _server) = connected_fixture(
        aiden_json::json!({ "tools": {}, "extensions": { "private/stale": {} } }),
        move |_method, _params| {
            let entered = entered_for_use.clone();
            let release = release_for_use.clone();
            let released = released_for_use.clone();
            Box::pin(async move {
                entered.notify_one();
                while !released.load(Ordering::SeqCst) {
                    release.notified().await;
                }
                Some(ServerReply::Result(tools_list(Vec::new(), None)))
            })
        },
    )
    .await;
    let closes_for_run = closes.clone();
    let generation = attempts.generation("server");
    let stale = {
        let attempts = attempts.clone();
        let client = fixture_client.clone();
        let closes = closes_for_run.clone();
        tokio::spawn(async move {
            attempts
                .run(
                    "server",
                    generation,
                    || aiden_json::json!({ "version": 1 }),
                    |_value, _current| Box::pin(async { Ok(()) }),
                    move |_value, current| {
                        let client = client.clone();
                        Box::pin(async move {
                            inspect_initialized_mcp_status(client.as_ref(), Arc::new(move || current())).await
                        })
                    },
                    move |_value| {
                        let closes = closes.clone();
                        Box::pin(async move {
                            closes.fetch_add(1, Ordering::SeqCst);
                        })
                    },
                )
                .await
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
        .await
        .expect("status discovery started");
    attempts.disconnect("server").await;
    released.store(true, Ordering::SeqCst);
    release.notify_waiters();
    assert!(stale.await.unwrap().unwrap_err().message().contains("superseded"));
    let (replacement_client, _replacement_server) = connected_fixture(aiden_json::json!({}), |_method, _params| {
        Box::pin(async { Some(ServerReply::Error { code: -32603, message: "must not discover".to_owned() }) })
    })
    .await;
    let closes_for_replacement = closes.clone();
    let replacement = attempts
        .run(
            "server",
            attempts.generation("server"),
            || aiden_json::json!({ "version": 2 }),
            |_value, _current| Box::pin(async { Ok(()) }),
            move |_value, current| {
                let client = replacement_client.clone();
                Box::pin(
                    async move { inspect_initialized_mcp_status(client.as_ref(), Arc::new(move || current())).await },
                )
            },
            move |_value| {
                let closes = closes_for_replacement.clone();
                Box::pin(async move {
                    closes.fetch_add(1, Ordering::SeqCst);
                })
            },
        )
        .await
        .unwrap();
    assert_eq!(replacement.server_capabilities, Some(aiden_json::json!({})));
    assert!(closes.load(Ordering::SeqCst) >= 2);
}

/// ts: status includes later pages and preserves capabilities when pagination is incomplete
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_includes_later_pages_and_preserves_capabilities_when_pagination_is_incomplete() {
    let fail_second = Arc::new(AtomicBool::new(false));
    let fail_for_responder = fail_second.clone();
    let (client, _server) = connected_fixture(aiden_json::json!({ "tools": {} }), move |_method, params| {
        let fail_second = fail_for_responder.clone();
        Box::pin(async move {
            let cursor = params.as_ref().and_then(|params| params.get("cursor")).and_then(Value::as_str);
            if cursor == Some("next") {
                if fail_second.load(Ordering::SeqCst) {
                    return Some(ServerReply::Error { code: -32603, message: "later page unavailable".to_owned() });
                }
                return Some(ServerReply::Result(tools_list(vec![tool("last")], None)));
            }
            Some(ServerReply::Result(tools_list(vec![tool("first")], Some("next"))))
        })
    })
    .await;
    let status = inspect_initialized_mcp_status(client.as_ref(), Arc::new(|| true)).await.unwrap();
    assert_eq!(status.connected, true);
    assert_eq!(status.tools, vec!["first".to_owned(), "last".to_owned()]);
    assert_eq!(status.tool_count, 2);
    assert_eq!(status.server_capabilities, Some(aiden_json::json!({ "tools": {} })));
    fail_second.store(true, Ordering::SeqCst);
    let failed = inspect_initialized_mcp_status(client.as_ref(), Arc::new(|| true)).await.unwrap();
    assert_eq!(failed.connected, false);
    assert!(failed.tools.is_empty());
    assert_eq!(failed.server_capabilities, Some(aiden_json::json!({ "tools": {} })));
    assert!(failed.error.as_deref().unwrap_or_default().contains("later page unavailable"));
}
