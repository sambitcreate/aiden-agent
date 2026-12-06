//! port-of: main/services/mcp-resources.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value, json};
use aiden_mcp::config_lease::McpConfigurationLeaseRegistry;
use aiden_mcp::identity::{McpToolNamingServer, mcp_agent_tool_name};
use aiden_mcp::resources::{
    LiveResourceClient, MCP_RESOURCE_LIMITS, McpResourceClient, McpResourcePart, McpResourceTool,
    McpResourceToolResult, create_mcp_resource_tool, mcp_resource_tool_name,
};
use aiden_mcp::rpc::{AbortSignal, CallOptions, McpError, McpFuture};
use aiden_mcp::server::McpServer;
use aiden_mcp::testing::{ServerReply, connected_fixture};
use tokio::sync::Notify;

type Reply = Arc<dyn Fn(Option<Value>) -> McpFuture<'static, Result<Value, McpError>> + Send + Sync>;
type ReadReply = Arc<dyn Fn(String) -> McpFuture<'static, Result<Value, McpError>> + Send + Sync>;

#[derive(Clone)]
struct Port {
    list: Reply,
    templates: Reply,
    read: ReadReply,
}

impl McpResourceClient for Port {
    fn list_resources<'a>(
        &'a self,
        params: Option<Value>,
        _options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        (self.list)(params)
    }

    fn list_resource_templates<'a>(
        &'a self,
        params: Option<Value>,
        _options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        (self.templates)(params)
    }

    fn read_resource<'a>(&'a self, params: Value, _options: CallOptions) -> McpFuture<'a, Result<Value, McpError>> {
        let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default().to_owned();
        (self.read)(uri)
    }
}

fn value(result: Value) -> McpFuture<'static, Result<Value, McpError>> {
    Box::pin(async move { Ok(result) })
}

fn failure(error: McpError) -> McpFuture<'static, Result<Value, McpError>> {
    Box::pin(async move { Err(error) })
}

fn ok(value: Value) -> Reply {
    Arc::new(move |_| {
        let value = value.clone();
        Box::pin(async move { Ok(value) })
    })
}

fn default_read() -> ReadReply {
    Arc::new(|uri| Box::pin(async move { Ok(json!({ "contents": [{ "uri": uri, "text": "private text" }] })) }))
}

/// The resource port the test fixture declares (`port`).
fn port() -> Port {
    Port {
        list: ok(json!({ "resources": [{ "name": "Document", "uri": "memo://private/one" }] })),
        templates: ok(json!({ "resourceTemplates": [{ "name": "Search", "uriTemplate": "memo://private/{query}" }] })),
        read: default_read(),
    }
}

fn server(id: &str) -> McpServer {
    McpServer { id: id.to_owned(), name: "Same label".to_owned(), ..McpServer::default() }
}

fn fixture(port: Port, id: &str) -> (McpConfigurationLeaseRegistry, McpResourceTool) {
    let registry = McpConfigurationLeaseRegistry::new();
    let lease = registry.acquire(id).expect("lease");
    (registry, create_mcp_resource_tool(&server(id), Arc::new(port), lease))
}

async fn invoke(tool: &McpResourceTool, args: Value, signal: Option<&AbortSignal>) -> Value {
    let result = tool.execute(&args, signal).await.expect("tool call");
    let text = result.text().expect("text content").to_owned();
    aiden_json::parse(&text).expect("tool content is JSON")
}

async fn rejected(tool: &McpResourceTool, args: Value) -> String {
    let error = tool.execute(&args, None).await.expect_err("tool call rejects");
    error.to_string()
}

fn list_args() -> Value {
    json!({ "action": "list" })
}

fn read_args(handle: &str) -> Value {
    json!({ "action": "read", "handle": handle })
}

fn resources(listed: &Value) -> Vec<Value> {
    listed.get("resources").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn handle(listed: &Value, index: usize) -> String {
    resources(listed)[index].get("handle").and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn byte_len(value: &Value) -> usize {
    aiden_json::to_string(value).len()
}

#[derive(Clone)]
struct Barrier {
    entered: Arc<Notify>,
    was_entered: Arc<AtomicBool>,
    release: Arc<Notify>,
    released: Arc<AtomicBool>,
}

impl Barrier {
    fn new() -> Self {
        Self {
            entered: Arc::new(Notify::new()),
            was_entered: Arc::new(AtomicBool::new(false)),
            release: Arc::new(Notify::new()),
            released: Arc::new(AtomicBool::new(false)),
        }
    }

    fn enter(&self) {
        self.was_entered.store(true, Ordering::SeqCst);
        self.entered.notify_waiters();
    }

    fn open(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.release.notify_waiters();
    }

    async fn entered(&self) {
        while !self.was_entered.load(Ordering::SeqCst) {
            self.entered.notified().await;
        }
    }

    async fn wait(&self) {
        while !self.released.load(Ordering::SeqCst) {
            self.release.notified().await;
        }
    }
}

fn png() -> &'static str {
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg=="
}

/// ts: real resources-only server lists pages/templates and reads only expanded handles
#[tokio::test]
async fn real_resources_only_server_lists_pages_templates_and_reads_only_expanded_handles() {
    let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let (client, fixture_server) = connected_fixture(json!({ "resources": {} }), move |method, params| {
        let recorded = recorded.clone();
        Box::pin(async move {
            match method.as_str() {
                "resources/list" => {
                    let cursor = params
                        .as_ref()
                        .and_then(|params| params.get("cursor"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let mut result = Object::new();
                    if cursor.is_some() {
                        result.insert("resources", json!([{ "name": "Second", "uri": "memo://two" }]));
                    } else {
                        result.insert("resources", json!([{ "name": "First", "uri": "memo://one" }]));
                        result.insert("nextCursor", Value::from("page-two"));
                    }
                    Some(ServerReply::Result(Value::Object(result)))
                }
                "resources/templates/list" => Some(ServerReply::Result(
                    json!({ "resourceTemplates": [{ "name": "Query", "uriTemplate": "memo://query/{q}" }] }),
                )),
                "resources/read" => {
                    let uri = params
                        .as_ref()
                        .and_then(|params| params.get("uri"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    recorded.lock().unwrap_or_else(PoisonError::into_inner).push(uri.clone());
                    Some(ServerReply::Result(json!({ "contents": [{ "uri": uri, "text": "read" }] })))
                }
                _ => None,
            }
        })
    })
    .await;
    let registry = McpConfigurationLeaseRegistry::new();
    let lease = registry.acquire("server-a").expect("lease");
    let tool = create_mcp_resource_tool(&server("server-a"), Arc::new(LiveResourceClient(client.clone())), lease);
    let listed = invoke(&tool, list_args(), None).await;
    assert_eq!(resources(&listed).len(), 3);
    let first = handle(&listed, 0);
    let template = handle(&listed, 2);
    invoke(&tool, read_args(&first), None).await;
    invoke(&tool, json!({ "action": "read", "handle": template, "variables": { "q": "a/b ?" } }), None).await;
    assert_eq!(
        *requests.lock().unwrap_or_else(PoisonError::into_inner),
        vec!["memo://one".to_owned(), "memo://query/a%2Fb%20%3F".to_owned()]
    );
    let _ = fixture_server;
}

/// ts: server, generation, raw URI and remote-tool identities cannot cross authority boundaries
#[tokio::test]
async fn server_generation_raw_uri_and_remote_tool_identities_cannot_cross_authority_boundaries() {
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let blocked = Port {
        read: Arc::new(move |uri| {
            counter.fetch_add(1, Ordering::SeqCst);
            value(json!({ "contents": [], "uri": uri }))
        }),
        ..port()
    };
    let (_, a) = fixture(blocked.clone(), "server-a");
    let (_, b) = fixture(blocked.clone(), "server-b");
    let (_, fresh) = fixture(blocked, "server-a");
    assert!(rejected(&a, read_args("memo://private/one")).await.contains("List this server"));
    let listed = invoke(&a, list_args(), None).await;
    invoke(&b, list_args(), None).await;
    invoke(&fresh, list_args(), None).await;
    let raw = handle(&listed, 0);
    for tool in [&b, &fresh] {
        assert!(rejected(tool, read_args(&raw)).await.contains("does not belong"));
    }
    assert!(rejected(&a, read_args("memo://private/one")).await.contains("does not belong"));
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert_ne!(a.name(), b.name());
    let identity = McpToolNamingServer::new("server-a", "Same label");
    let configured = [identity.clone()];
    let named = |tool: &str| mcp_agent_tool_name(&identity, tool, &configured, &[tool.to_owned()]);
    assert_ne!(mcp_resource_tool_name(&server("server-a")), named("resources"));
    assert_ne!(mcp_resource_tool_name(&server("server-a")), named(&mcp_resource_tool_name(&server("server-a"))));
}

/// ts: inventory is frozen for a generation despite subsequent remote list changes
#[tokio::test]
async fn inventory_is_frozen_for_a_generation_despite_subsequent_remote_list_changes() {
    let uri = Arc::new(Mutex::new("memo://first".to_owned()));
    let lists = Arc::new(AtomicUsize::new(0));
    let uri_for_list = uri.clone();
    let lists_for_list = lists.clone();
    let tool = fixture(
        Port {
            list: Arc::new(move |_| {
                lists_for_list.fetch_add(1, Ordering::SeqCst);
                let uri = uri_for_list.lock().unwrap_or_else(PoisonError::into_inner).clone();
                value(json!({ "resources": [{ "name": "Doc", "uri": uri }] }))
            }),
            ..port()
        },
        "server-a",
    )
    .1;
    let first = invoke(&tool, list_args(), None).await;
    *uri.lock().unwrap_or_else(PoisonError::into_inner) = "memo://replacement".to_owned();
    assert_eq!(invoke(&tool, list_args(), None).await, first);
    assert_eq!(lists.load(Ordering::SeqCst), 1);
}

/// ts: real resource lists ending with nextCursor ${JSON.stringify(end)} publish every page
#[tokio::test]
async fn real_resource_lists_ending_with_next_cursor_end_marker_publish_every_page() {
    for end in [Value::Null, Value::from("")] {
        resource_lists_ending(end).await;
    }
}

async fn resource_lists_ending(end: Value) {
    let methods: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = methods.clone();
    let end_for_list = end.clone();
    let (client, _server) = connected_fixture(json!({ "resources": {} }), move |method, params| {
        let recorded = recorded.clone();
        let end = end_for_list.clone();
        Box::pin(async move {
            if method != "initialize" {
                recorded.lock().unwrap_or_else(PoisonError::into_inner).push(method.clone());
            }
            let cursor =
                params.as_ref().and_then(|params| params.get("cursor")).and_then(Value::as_str).map(str::to_owned);
            match method.as_str() {
                "resources/list" => {
                    let mut result = Object::new();
                    if cursor.is_some() {
                        result.insert("resources", json!([{ "name": "Second", "uri": "memo://two" }]));
                        result.insert("nextCursor", end);
                    } else {
                        result.insert("resources", json!([{ "name": "First", "uri": "memo://one" }]));
                        result.insert("nextCursor", Value::from("page-two"));
                    }
                    Some(ServerReply::Result(Value::Object(result)))
                }
                "resources/templates/list" => {
                    let mut result = Object::new();
                    result.insert("resourceTemplates", json!([{ "name": "Query", "uriTemplate": "memo://query/{q}" }]));
                    result.insert("nextCursor", end);
                    Some(ServerReply::Result(Value::Object(result)))
                }
                _ => None,
            }
        })
    })
    .await;
    let registry = McpConfigurationLeaseRegistry::new();
    let lease = registry.acquire("server-a").expect("lease");
    let tool = create_mcp_resource_tool(&server("server-a"), Arc::new(LiveResourceClient(client)), lease);
    let listed = invoke(&tool, list_args(), None).await;
    let names: Vec<String> = resources(&listed)
        .iter()
        .map(|entry| entry.get("name").and_then(Value::as_str).unwrap_or_default().to_owned())
        .collect();
    assert_eq!(names, vec!["First", "Second", "Query"]);
    let methods: Vec<String> = methods
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|method| *method != "initialize")
        .cloned()
        .collect();
    assert_eq!(methods, vec!["resources/list", "resources/list", "resources/templates/list"]);
}

/// ts: pagination cycles and excess pages or entries list a truncated inventory; oversized metadata fails closed
#[tokio::test]
async fn pagination_cycles_and_excess_pages_or_entries_list_a_truncated_inventory_oversized_metadata_fails_closed() {
    let repeating = Port {
        list: ok(json!({ "resources": [{ "name": "Doc", "uri": "memo://one" }], "nextCursor": "repeat" })),
        ..port()
    };
    let incrementing = Port {
        list: Arc::new(|params| {
            let cursor =
                params.as_ref().and_then(|params| params.get("cursor")).and_then(Value::as_str).map(str::to_owned);
            let next = cursor.as_deref().and_then(|cursor| cursor.parse::<u64>().ok()).unwrap_or(0) + 1;
            value(json!({
                "resources": [{
                    "name": format!("Doc {}", cursor.as_deref().unwrap_or("0")),
                    "uri": format!("memo://{}", cursor.as_deref().unwrap_or("0")),
                }],
                "nextCursor": next.to_string(),
            }))
        }),
        ..port()
    };
    let excess = Port {
        list: ok(json!({
            "resources": (0..129)
                .map(|index| json!({ "name": "Doc", "uri": format!("memo://{index}") }))
                .collect::<Vec<Value>>(),
        })),
        ..port()
    };
    for client in [repeating, incrementing, excess] {
        let tool = fixture(client, "server-a").1;
        let listed = invoke(&tool, list_args(), None).await;
        assert_eq!(listed.get("truncated"), Some(&Value::Bool(true)));
        let count = resources(&listed).len();
        assert!((1..=MCP_RESOURCE_LIMITS.entries).contains(&count), "{count}");
        assert!(byte_len(&listed) <= MCP_RESOURCE_LIMITS.bytes);
        // Every listed handle stays readable; nothing beyond the listing is.
        let first = handle(&listed, 0);
        let read = invoke(&tool, read_args(&first), None).await;
        assert_eq!(read.get("contents").and_then(Value::as_array).map(Vec::len), Some(1));
        assert!(rejected(&tool, read_args("forged")).await.contains("does not belong"));
    }
    let complete = fixture(port(), "server-a").1;
    assert_eq!(invoke(&complete, list_args(), None).await.get("truncated"), None);
    let oversized = fixture(
        Port { list: ok(json!({ "resources": [{ "name": "x".repeat(2049), "uri": "memo://one" }] })), ..port() },
        "server-a",
    )
    .1;
    let error = rejected(&oversized, list_args()).await;
    assert!(error.contains("bounds") || error.contains("limit"), "{error}");
}

/// ts: large listings stop within the response budget instead of failing
#[tokio::test]
async fn large_listings_stop_within_the_response_budget_instead_of_failing() {
    let tool = fixture(
        Port {
            list: ok(json!({
                "resources": (0..100)
                    .map(|index| json!({
                        "name": format!("Doc {index} {}", "n".repeat(400)),
                        "uri": format!("memo://{index}"),
                    }))
                    .collect::<Vec<Value>>(),
            })),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&tool, list_args(), None).await;
    assert_eq!(listed.get("truncated"), Some(&Value::Bool(true)));
    let count = resources(&listed).len();
    assert!(count > 10 && count < 100, "{count}");
    assert!(byte_len(&listed) <= MCP_RESOURCE_LIMITS.bytes);
}

/// ts: a listing that ends within the truncation note's bytes of the limit still lists, and listing again reuses it
#[tokio::test]
async fn a_listing_that_ends_within_the_truncation_notes_bytes_of_the_limit_still_lists_and_listing_again_reuses_it() {
    for pad in 0..100 {
        let tool = fixture(
            Port {
                list: ok(json!({
                    "resources": (0..128)
                        .map(|index| json!({
                            "name": format!("Doc {index} {}", "n".repeat(300 + pad)),
                            "uri": format!("memo://{index}"),
                        }))
                        .collect::<Vec<Value>>(),
                })),
                templates: ok(json!({ "resourceTemplates": [] })),
                ..port()
            },
            "server-a",
        )
        .1;
        let listed = invoke(&tool, list_args(), None).await;
        assert_eq!(listed.get("truncated"), Some(&Value::Bool(true)), "pad {pad}");
        assert!(byte_len(&listed) <= MCP_RESOURCE_LIMITS.bytes, "pad {pad}");
        let again = invoke(&tool, list_args(), None).await;
        let handles = |listed: &Value| {
            resources(listed)
                .iter()
                .map(|entry| entry.get("handle").and_then(Value::as_str).unwrap_or_default().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(handles(&again), handles(&listed), "pad {pad}");
    }
}

/// ts: configuration revocation and cancellation fence dispatch and discard late responses
#[tokio::test]
async fn configuration_revocation_and_cancellation_fence_dispatch_and_discard_late_responses() {
    for action in ["list", "read"] {
        for revoke in [false, true] {
            let barrier = Barrier::new();
            let blocked = {
                let barrier = barrier.clone();
                Arc::new(move || {
                    let barrier = barrier.clone();
                    Box::pin(async move {
                        barrier.enter();
                        barrier.wait().await;
                    })
                })
            };
            let read = {
                let blocked = blocked.clone();
                Arc::new(move |uri: String| -> McpFuture<'static, Result<Value, McpError>> {
                    let blocked = blocked.clone();
                    Box::pin(async move {
                        blocked().await;
                        Ok(json!({ "contents": [{ "uri": uri, "text": "late private data" }] }))
                    })
                })
            };
            let client = if action == "list" {
                Port {
                    list: {
                        let blocked = blocked.clone();
                        Arc::new(move |_| {
                            let blocked = blocked.clone();
                            Box::pin(async move {
                                blocked().await;
                                Ok(json!({ "resources": [] }))
                            })
                        })
                    },
                    ..port()
                }
            } else {
                Port { read, ..port() }
            };
            let (registry, tool) = fixture(client, "server-a");
            let tool = Arc::new(tool);
            let controller = AbortSignal::new();
            let args = if action == "list" {
                list_args()
            } else {
                read_args(&handle(&invoke(&tool, list_args(), None).await, 0))
            };
            let pending = {
                let tool = tool.clone();
                let signal = controller.clone();
                tokio::spawn(async move { tool.execute(&args, Some(&signal)).await })
            };
            barrier.entered().await;
            if revoke {
                registry.invalidate("server-a").expect("invalidate");
            } else {
                controller.abort(McpError::cancelled("caller stopped"));
            }
            barrier.open();
            let outcome = pending.await.expect("task");
            assert!(outcome.is_err(), "action {action} revoke {revoke}");
            if revoke {
                let error = tool.execute(&list_args(), None).await.expect_err("revoked");
                assert!(error.to_string().contains("configuration changed"));
            }
        }
    }
}

/// ts: template variable set is exact and static resources reject variables
#[tokio::test]
async fn template_variable_set_is_exact_and_static_resources_reject_variables() {
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let tool = fixture(
        Port {
            read: Arc::new(move |uri| {
                counter.fetch_add(1, Ordering::SeqCst);
                value(json!({ "contents": [], "uri": uri }))
            }),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&tool, list_args(), None).await;
    let template = handle(&listed, 1);
    let static_handle = handle(&listed, 0);
    for variables in
        [json!({}), json!({ "query": "x", "extra": "y" }), json!({ "query": 1 }), json!({ "query": "x".repeat(2049) })]
    {
        let error = tool
            .execute(&json!({ "action": "read", "handle": template, "variables": variables }), None)
            .await
            .expect_err("invalid variables");
        assert!(!error.to_string().is_empty());
    }
    assert!(
        tool.execute(&json!({ "action": "read", "handle": static_handle, "variables": { "query": "x" } }), None)
            .await
            .is_err()
    );
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

/// ts: oversized resource text keeps its start and end with the full size; URI metadata still fails closed
#[tokio::test]
async fn oversized_resource_text_keeps_its_start_and_end_with_the_full_size_uri_metadata_still_fails_closed() {
    let invalid = fixture(
        Port {
            read: Arc::new(|_| value(json!({ "contents": [{ "uri": "x".repeat(2049), "text": "secret" }] }))),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&invalid, list_args(), None).await;
    let error = invalid.execute(&read_args(&handle(&listed, 0)), None).await.expect_err("oversized uri");
    assert!(error.to_string().contains("bounds") || error.to_string().contains("limit"));
    let text = format!("START{}END-OF-RESOURCE", "é\n\"".repeat(MCP_RESOURCE_LIMITS.bytes));
    let large = fixture(
        Port {
            read: Arc::new({
                let text = text.clone();
                move |uri| {
                    let text = text.clone();
                    value(json!({
                        "contents": [
                            { "uri": uri, "text": text },
                            { "uri": uri, "text": "second" },
                        ],
                    }))
                }
            }),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&large, list_args(), None).await;
    let read = large.execute(&read_args(&handle(&listed, 0)), None).await.expect("large read");
    let serialized = read.text().expect("text").to_owned();
    assert!(serialized.len() <= MCP_RESOURCE_LIMITS.bytes);
    let result = aiden_json::parse(&serialized).expect("json");
    let contents = result.get("contents").and_then(Value::as_array).cloned().unwrap_or_default();
    let first = contents[0].get("text").and_then(Value::as_str).unwrap_or_default();
    assert!(first.starts_with("START"));
    assert!(first.ends_with("END-OF-RESOURCE"));
    assert!(first.contains(&format!("{} bytes in full", text.len())));
    // Later blocks that no longer fit are named, never silently dropped.
    assert_eq!(contents.len(), 2);
    let second_text = contents[1].get("text").and_then(Value::as_str).unwrap_or_default();
    let second_omitted = contents[1].get("omitted").and_then(Value::as_str).unwrap_or_default();
    assert!(second_text == "second" || second_omitted.contains("omitted"));

    let binary = fixture(
        Port {
            read: Arc::new(|uri| value(json!({ "contents": [{ "uri": uri, "blob": "secret binary" }] }))),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&binary, list_args(), None).await;
    let read = invoke(&binary, read_args(&handle(&listed, 0)), None).await;
    let contents = read.get("contents").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(contents[0].get("omitted").and_then(Value::as_str).is_some());
    assert!(!aiden_json::to_string(&read).contains("secret binary"));
}

/// ts: optional discovery methods may be absent, but other errors are never treated as empty inventories
#[tokio::test]
async fn optional_discovery_methods_may_be_absent_but_other_errors_are_never_treated_as_empty_inventories() {
    let absent = fixture(
        Port { templates: Arc::new(|_| failure(McpError::protocol(-32601, "unsupported"))), ..port() },
        "server-a",
    )
    .1;
    assert_eq!(resources(&invoke(&absent, list_args(), None).await).len(), 1);
    let failing =
        fixture(Port { templates: Arc::new(|_| failure(McpError::io("unauthorized"))), ..port() }, "server-a").1;
    assert!(rejected(&failing, list_args()).await.contains("unauthorized"));
}

/// ts: repeated template variable names require one value and expand every occurrence
#[tokio::test]
async fn repeated_template_variable_names_require_one_value_and_expand_every_occurrence() {
    let tool = fixture(
        Port {
            templates: ok(json!({ "resourceTemplates": [{ "name": "Repeated", "uriTemplate": "memo://{id}/{id}" }] })),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&tool, list_args(), None).await;
    let result =
        invoke(&tool, json!({ "action": "read", "handle": handle(&listed, 1), "variables": { "id": "one" } }), None)
            .await;
    assert_eq!(result.get("requestedUri").and_then(Value::as_str), Some("memo://one/one"));
}

/// ts: derived response URIs are data, never handles or additional read dispatches
#[tokio::test]
async fn derived_response_uris_are_data_never_handles_or_additional_read_dispatches() {
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let tool = fixture(
        Port {
            read: Arc::new(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                value(json!({
                    "contents": [
                        { "uri": "memo://derived/one", "text": "one" },
                        { "uri": "memo://derived/two", "text": "two" },
                    ],
                }))
            }),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&tool, list_args(), None).await;
    let result = invoke(&tool, read_args(&handle(&listed, 0)), None).await;
    assert_eq!(result.get("requestedUri").and_then(Value::as_str), Some("memo://private/one"));
    let contents = result.get("contents").and_then(Value::as_array).cloned().unwrap_or_default();
    assert_eq!(contents.len(), 2);
    let derived = contents[0].get("uri").and_then(Value::as_str).unwrap_or_default().to_owned();
    assert!(rejected(&tool, read_args(&derived)).await.contains("does not belong"));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

/// ts: cancelled concurrent discovery publishes no handles and a subsequent call can retry
#[tokio::test]
async fn cancelled_concurrent_discovery_publishes_no_handles_and_a_subsequent_call_can_retry() {
    let barrier = Barrier::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let tool = Arc::new(
        fixture(
            Port {
                list: Arc::new({
                    let barrier = barrier.clone();
                    move |_| {
                        let barrier = barrier.clone();
                        let counter = counter.clone();
                        Box::pin(async move {
                            if counter.fetch_add(1, Ordering::SeqCst) + 1 == 1 {
                                barrier.enter();
                                barrier.wait().await;
                            }
                            Ok(json!({ "resources": [{ "uri": "memo://one", "name": "One" }] }))
                        })
                    }
                }),
                ..port()
            },
            "server-a",
        )
        .1,
    );
    let controller = AbortSignal::new();
    let first = {
        let tool = tool.clone();
        let signal = controller.clone();
        tokio::spawn(async move { tool.execute(&list_args(), Some(&signal)).await })
    };
    barrier.entered().await;
    let concurrent = {
        let tool = tool.clone();
        tokio::spawn(async move { tool.execute(&list_args(), None).await })
    };
    controller.abort(McpError::cancelled("stopped"));
    barrier.open();
    assert!(first.await.expect("task").is_err());
    assert!(concurrent.await.expect("task").is_err());
    let result = invoke(&tool, list_args(), None).await;
    assert_eq!(resources(&result).len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(invoke(&tool, list_args(), None).await, result);
}

/// ts: multi-variable templates fail closed before SDK expansion can escape URI authority
#[tokio::test]
async fn multi_variable_templates_fail_closed_before_sdk_expansion_can_escape_uri_authority() {
    for operator in ["", "+", "#", ".", "/", ";", "?", "&"] {
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let template = format!("https://{{{{{operator}}}tenant,version}}.example.com/data");
        let tool = fixture(
            Port {
                templates: ok(json!({ "resourceTemplates": [{ "name": "Tenant", "uriTemplate": template }] })),
                read: Arc::new(move |_| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    value(json!({ "contents": [] }))
                }),
                ..port()
            },
            "server-a",
        )
        .1;
        let error = rejected(&tool, list_args()).await;
        assert!(error.contains("Unsupported MCP resource template"), "{operator}: {error}");
        let error = tool
            .execute(
                &json!({
                    "action": "read",
                    "handle": "unpublished",
                    "variables": { "tenant": "x@attacker.example#/?&=%", "version": "v1" },
                }),
                None,
            )
            .await
            .expect_err("unpublished handle");
        assert!(error.to_string().contains("List this server"));
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }
}

/// ts: single-variable expressions encode reserved input and retain exact variable/length gates
#[tokio::test]
async fn single_variable_expressions_encode_reserved_input_and_retain_exact_variable_length_gates() {
    let requested: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = requested.clone();
    let tool = fixture(
        Port {
            templates: ok(
                json!({ "resourceTemplates": [{ "name": "Tenant", "uriTemplate": "https://{tenant}.example.com/data/{version}" }] }),
            ),
            read: Arc::new(move |uri| {
                recorded.lock().unwrap_or_else(PoisonError::into_inner).push(uri);
                value(json!({ "contents": [] }))
            }),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&tool, list_args(), None).await;
    let handle = handle(&listed, 1);
    invoke(
        &tool,
        json!({
            "action": "read",
            "handle": handle,
            "variables": { "tenant": "x@attacker.example#", "version": "v1/?&=%" },
        }),
        None,
    )
    .await;
    assert_eq!(
        *requested.lock().unwrap_or_else(PoisonError::into_inner),
        vec!["https://x%40attacker.example%23.example.com/data/v1%2F%3F%26%3D%25".to_owned()]
    );
    for variables in [
        json!({ "tenant": "x" }),
        json!({ "tenant": "x", "version": "v1", "extra": "y" }),
        json!({ "tenant": "x".repeat(2049), "version": "v1" }),
    ] {
        assert!(
            tool.execute(&json!({ "action": "read", "handle": handle, "variables": variables }), None).await.is_err()
        );
    }
    assert_eq!(requested.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
}

/// ts: discovery rejects unsupported single-variable operators and modifiers before publishing any handles
#[tokio::test]
async fn discovery_rejects_unsupported_single_variable_operators_and_modifiers_before_publishing_any_handles() {
    for expression in
        [";id", "?id", "&id", "+id", "#id", ".id", "/id", "id:3", "id*", "id,other", "id.other", "%69d", "", "{id"]
    {
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let template = format!("memo://root/{{{expression}}}");
        let tool = fixture(
            Port {
                templates: ok(json!({ "resourceTemplates": [{ "name": "Unsupported", "uriTemplate": template }] })),
                read: Arc::new(move |_| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    value(json!({ "contents": [] }))
                }),
                ..port()
            },
            "server-a",
        )
        .1;
        let error = rejected(&tool, list_args()).await;
        assert!(error.contains("Unsupported") || error.contains("Malformed"), "{expression}: {error}");
        let error = tool
            .execute(&json!({ "action": "read", "handle": "unpublished", "variables": { "id": "x" } }), None)
            .await
            .expect_err("unpublished");
        assert!(error.to_string().contains("List this server"), "{expression}");
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }
}

/// ts: accepted plain expansions encode every reserved character and Unicode without double encoding literals
#[tokio::test]
async fn accepted_plain_expansions_encode_every_reserved_character_and_unicode_without_double_encoding_literals() {
    let tool = fixture(
        Port {
            templates: ok(
                json!({ "resourceTemplates": [{ "name": "Plain", "uriTemplate": "memo://root/%20/{id}/{id}" }] }),
            ),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&tool, list_args(), None).await;
    let result = invoke(
        &tool,
        json!({
            "action": "read",
            "handle": handle(&listed, 1),
            "variables": { "id": "!'()*:/?#[]@%é" },
        }),
        None,
    )
    .await;
    let encoded = "%21%27%28%29%2A%3A%2F%3F%23%5B%5D%40%25%C3%A9";
    assert_eq!(
        result.get("requestedUri").and_then(Value::as_str).map(str::to_owned),
        Some(format!("memo://root/%20/{encoded}/{encoded}"))
    );
}

/// ts: resource reads return bounded raster content with URI metadata and no inline binary strings
#[tokio::test]
async fn resource_reads_return_bounded_raster_content_with_uri_metadata_and_no_inline_binary_strings() {
    let tool = fixture(
        Port {
            read: Arc::new(|uri| {
                value(json!({
                    "contents": [
                        { "uri": uri, "text": "A small diagram" },
                        { "uri": "memo://image", "mimeType": "image/png", "blob": png() },
                        { "uri": "memo://binary", "mimeType": "application/octet-stream", "blob": "cHJpdmF0ZSBiaW5hcnk=" },
                    ],
                }))
            }),
            ..port()
        },
        "server-a",
    )
    .1;
    let listed = invoke(&tool, list_args(), None).await;
    let result: McpResourceToolResult = tool.execute(&read_args(&handle(&listed, 0)), None).await.expect("read");
    assert_eq!(
        result.content[1],
        aiden_mcp::resources::McpResourcePart::Image { mime_type: "image/png".to_owned(), data: png().to_owned() }
    );
    let metadata = aiden_json::parse(result.text().expect("text")).expect("json");
    assert_eq!(metadata.get("requestedUri").and_then(Value::as_str), Some("memo://private/one"));
    let contents = metadata.get("contents").and_then(Value::as_array).cloned().unwrap_or_default();
    assert_eq!(contents[0].get("text").and_then(Value::as_str), Some("A small diagram"));
    assert_eq!(contents[1].get("uri").and_then(Value::as_str), Some("memo://image"));
    assert!(contents[1].get("image").and_then(Value::as_str).unwrap_or_default().contains("Attached"));
    assert!(contents[2].get("omitted").and_then(Value::as_str).unwrap_or_default().contains("no file was created"));
    assert!(!aiden_json::to_string(&metadata).contains(png()));
    let serialized = aiden_json::to_string(&json!({
        "text": result.text().unwrap_or_default(),
        "images": result.content.iter().filter(|part| matches!(part, aiden_mcp::resources::McpResourcePart::Image { .. })).count(),
    }));
    assert!(!serialized.contains("cHJpdmF0ZSBiaW5hcnk="));
}

/// ts: resource image validation rejects MIME mismatch, malformed/oversized data and excess images
#[tokio::test]
async fn resource_image_validation_rejects_mime_mismatch_malformed_oversized_data_and_excess_images() {
    let mut blocks = vec![
        json!({ "uri": "memo://invalid/0", "mimeType": "image/png", "blob": "!!!!" }),
        json!({ "uri": "memo://invalid/1", "mimeType": "image/jpeg", "blob": png() }),
        json!({
            "uri": "memo://invalid/2",
            "mimeType": "image/png",
            "blob": base64_of(&vec![0u8; 2 * 1024 * 1024 + 1]),
        }),
        json!({ "uri": "memo://invalid/3", "mimeType": "image/svg+xml", "blob": base64_of(b"<svg/>") }),
    ];
    for index in 0..5 {
        blocks.push(json!({ "uri": format!("memo://valid/{index}"), "mimeType": "image/png", "blob": png() }));
    }
    let tool = fixture(Port { read: Arc::new(move |_| value(json!({ "contents": blocks }))), ..port() }, "server-a").1;
    let listed = invoke(&tool, list_args(), None).await;
    let result = tool.execute(&read_args(&handle(&listed, 0)), None).await.expect("read");
    let images = result.content.iter().filter(|part| matches!(part, McpResourcePart::Image { .. })).count();
    assert_eq!(images, 4);
    let metadata = aiden_json::parse(result.text().expect("text")).expect("json");
    let contents = metadata.get("contents").and_then(Value::as_array).cloned().unwrap_or_default();
    for index in [0, 1, 2, 3, 8] {
        assert!(
            contents[index].get("omitted").and_then(Value::as_str).unwrap_or_default().contains("image omitted"),
            "index {index}"
        );
    }
    let attached = contents.iter().filter(|part| part.get("image").is_some()).count();
    assert_eq!(attached, 4);
}

fn base64_of(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
