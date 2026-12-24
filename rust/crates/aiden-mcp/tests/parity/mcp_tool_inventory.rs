//! port-of: main/services/mcp-tool-inventory.test.ts

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_mcp::inventory::{
    COMPOSIO_WATCH_INVENTORY_LIMITS, MCP_TOOL_LIST_CHANGED, McpCapabilitySource, McpNotificationSource,
    McpOutputSchemaMode, McpToolCallParams, McpToolInventoryCache, McpToolInventoryLimits, McpToolInventoryOptions,
    McpToolPage, bounded_mcp_tool_page_reader, call_mcp_tool, call_mcp_tool_on_live_client, create_mcp_tool_call_guard,
    list_mcp_tool_inventory, list_mcp_tool_page, read_guarded_mcp_inventory,
};
use aiden_mcp::rpc::{AbortSignal, CallOptions, McpClient, McpError, McpFuture, Transport};
use aiden_mcp::testing::{
    ScriptedRequester, ServerReply, connected_fixture, in_memory_transport_pair, tools_capability,
    tools_capability_with_list_changed,
};
use tokio::sync::watch;

fn tool(name: &str) -> Value {
    aiden_json::json!({ "name": name, "inputSchema": { "type": "object" } })
}

fn tool_with(name: &str, extra: Value) -> Value {
    let mut object = aiden_json::json!({ "name": name, "inputSchema": { "type": "object" } });
    if let (Value::Object(object), Value::Object(extra)) = (&mut object, extra) {
        for (key, value) in extra {
            object.insert(key, value);
        }
    }
    object
}

fn page(tools: Vec<Value>, next_cursor: Option<&str>) -> McpToolPage {
    McpToolPage { tools, next_cursor: next_cursor.map(str::to_owned), reply_bytes: None }
}

async fn inventory(
    list_page: Arc<
        dyn Fn(Option<String>, AbortSignal) -> McpFuture<'static, Result<McpToolPage, McpError>> + Send + Sync,
    >,
) -> Result<Vec<Value>, McpError> {
    list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page,
        signal: None,
        assert_current: Arc::new(|| Ok(())),
        limits: None,
    })
    .await
}

/// A wire-level server whose every `tools/list` reply is `respond(page number)` (TS
/// `rawServerClient`), and a page reader over it bounded to `max_reply_bytes`.
async fn raw_page_reader(
    respond: impl Fn(usize) -> Value + Send + Sync + 'static,
    max_reply_bytes: usize,
) -> (
    Arc<McpClient>,
    Arc<AtomicUsize>,
    Arc<dyn Fn(Option<String>, AbortSignal) -> McpFuture<'static, Result<McpToolPage, McpError>> + Send + Sync>,
) {
    let pages = Arc::new(AtomicUsize::new(0));
    let counter = pages.clone();
    let respond = Arc::new(respond);
    let (client, _server) = connected_fixture(tools_capability(), move |_method, _params| {
        let page = counter.fetch_add(1, Ordering::SeqCst) + 1;
        let reply = respond(page);
        Box::pin(async move { Some(ServerReply::Result(reply)) })
    })
    .await;
    let reader_client = client.clone();
    let list_page = Arc::new(move |cursor: Option<String>, signal: AbortSignal| {
        let client = reader_client.clone();
        Box::pin(async move {
            let options = CallOptions { signal: Some(signal), ..CallOptions::default() };
            list_mcp_tool_page(client.as_ref(), cursor, options, None, Some(max_reply_bytes)).await
        }) as McpFuture<'static, Result<McpToolPage, McpError>>
    });
    (client, pages, list_page)
}

/// ts: foreground connector inventory enforces its transport budget before requesting a fifth raw RPC page
#[tokio::test]
async fn foreground_connector_inventory_enforces_its_transport_budget_before_requesting_a_fifth_raw_rpc_page() {
    let (client, pages, list_page) =
        raw_page_reader(|page| aiden_json::json!({ "tools": [], "nextCursor": format!("opaque-{page}") }), 256 * 1024)
            .await;
    let error = list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page,
        signal: None,
        assert_current: Arc::new(|| Ok(())),
        limits: Some(COMPOSIO_WATCH_INVENTORY_LIMITS),
    })
    .await
    .unwrap_err();
    assert!(error.message().contains("page limit"), "{}", error.message());
    assert_eq!(pages.load(Ordering::SeqCst), 4);
    client.close().await.ok();
}

/// ts: foreground raw tool/byte limits reject the whole inventory without requesting the following RPC page
#[tokio::test]
async fn foreground_raw_tool_byte_limits_reject_the_whole_inventory_without_requesting_the_following_rpc_page() {
    for mode in ["tools", "bytes", "aggregate"] {
        let limits = if mode == "aggregate" {
            McpToolInventoryLimits { max_pages: 4, max_tools: 128, max_page_bytes: 200, max_total_bytes: 250 }
        } else {
            COMPOSIO_WATCH_INVENTORY_LIMITS
        };
        let (client, pages, list_page) = raw_page_reader(
            move |_page| {
                let tools: Vec<Value> = if mode == "tools" {
                    (0..129).map(|index| tool(&format!("read_{index}"))).collect()
                } else {
                    Vec::new()
                };
                let filler = match mode {
                    "bytes" => 256 * 1024,
                    "aggregate" => 100,
                    _ => 0,
                };
                aiden_json::json!({ "tools": tools, "nextCursor": "later", "ignoredRawMetadata": "x".repeat(filler) })
            },
            limits.max_page_bytes,
        )
        .await;
        let error = list_mcp_tool_inventory(McpToolInventoryOptions {
            list_page,
            signal: None,
            assert_current: Arc::new(|| Ok(())),
            limits: Some(limits),
        })
        .await
        .unwrap_err();
        assert!(error.message().contains("limit"), "{mode}: {}", error.message());
        assert_eq!(pages.load(Ordering::SeqCst), if mode == "aggregate" { 2 } else { 1 }, "{mode}");
        client.close().await.ok();
    }
}

/// ts: the initiating foreground lifetime fences every raw inventory RPC page, including admission reads
#[tokio::test]
async fn the_initiating_foreground_lifetime_fences_every_raw_inventory_rpc_page_including_admission_reads() {
    use aiden_mcp::inventory::{BotConnectorForegroundLifetime, with_bot_connector_foreground_lifetime};

    for invalidate in ["abort", "authorization"] {
        let signal = AbortSignal::new();
        let current = Arc::new(AtomicBool::new(true));
        let signal_in_server = signal.clone();
        let current_in_server = Arc::clone(&current);
        let (client, pages, list_page) = raw_page_reader(
            move |_page| {
                if invalidate == "abort" {
                    signal_in_server.abort(McpError::cancelled("Foreground lifetime ended."));
                } else {
                    current_in_server.store(false, Ordering::SeqCst);
                }
                aiden_json::json!({ "tools": [], "nextCursor": "second" })
            },
            256 * 1024,
        )
        .await;
        let current_check = Arc::clone(&current);
        let lifetime = BotConnectorForegroundLifetime {
            signal,
            assert_current: Arc::new(move || {
                let is_current = current_check.load(Ordering::SeqCst);
                Box::pin(async move {
                    if !is_current {
                        return Err(McpError::io("Foreground authorization changed."));
                    }
                    Ok(())
                })
            }),
        };
        let result = with_bot_connector_foreground_lifetime(lifetime, async move {
            list_mcp_tool_inventory(McpToolInventoryOptions {
                list_page,
                signal: None,
                assert_current: Arc::new(|| Ok(())),
                limits: Some(COMPOSIO_WATCH_INVENTORY_LIMITS),
            })
            .await
        })
        .await;
        assert!(result.is_err(), "{invalidate}: expected rejection");
        assert_eq!(
            pages.load(Ordering::SeqCst),
            1,
            "{invalidate}: no next metadata page after the document or device lifetime ends"
        );
        client.close().await.ok();
    }
}

/// ts: background selected-metadata renewal fences every raw page after authorization changes
#[tokio::test]
async fn background_selected_metadata_renewal_fences_every_raw_page_after_authorization_changes() {
    use aiden_mcp::inventory::{
        BotConnectorMetadataRenewal, bot_connector_inventory_cache_only, with_bot_connector_cached_inventory_scope,
        with_bot_connector_metadata_renewal,
    };

    let current = Arc::new(AtomicBool::new(true));
    let current_in_server = Arc::clone(&current);
    let (client, pages, list_page) = raw_page_reader(
        move |_page| {
            current_in_server.store(false, Ordering::SeqCst);
            aiden_json::json!({ "tools": [], "nextCursor": "never-request" })
        },
        COMPOSIO_WATCH_INVENTORY_LIMITS.max_page_bytes,
    )
    .await;

    let current_check = Arc::clone(&current);
    with_bot_connector_cached_inventory_scope("selected", async move {
        let renewal = BotConnectorMetadataRenewal {
            server_id: "selected".to_owned(),
            signal: AbortSignal::new(),
            assert_current: Arc::new(move || {
                let is_current = current_check.load(Ordering::SeqCst);
                Box::pin(async move {
                    if !is_current {
                        return Err(McpError::io("source allowance revoked"));
                    }
                    Ok(())
                })
            }),
        };
        let err = with_bot_connector_metadata_renewal(renewal, async move {
            list_mcp_tool_inventory(McpToolInventoryOptions {
                list_page,
                signal: None,
                assert_current: Arc::new(|| Ok(())),
                limits: Some(COMPOSIO_WATCH_INVENTORY_LIMITS),
            })
            .await
        })
        .await
        .unwrap_err();
        assert!(err.message().contains("revoked"), "{}", err.message());
        assert!(bot_connector_inventory_cache_only());

        let switch_err = with_bot_connector_metadata_renewal(
            BotConnectorMetadataRenewal {
                server_id: "other".to_owned(),
                signal: AbortSignal::new(),
                assert_current: Arc::new(|| Box::pin(async { Ok(()) })),
            },
            async { Ok(()) },
        )
        .await
        .unwrap_err();
        assert!(switch_err.message().contains("cannot switch"), "{}", switch_err.message());
        Ok(())
    })
    .await
    .unwrap();

    assert_eq!(
        pages.load(Ordering::SeqCst),
        1,
        "no second page or replacement connector after the source lost authority"
    );
    client.close().await.ok();
}

/// ts: inventory follows opaque cursors and retains later-page schemas and annotations
#[tokio::test]
async fn inventory_follows_opaque_cursors_and_retains_later_page_schemas_and_annotations() {
    let cursors: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = cursors.clone();
    let result = inventory(Arc::new(move |cursor, _signal| {
        recorded.lock().unwrap().push(cursor.clone());
        Box::pin(async move {
            Ok(match cursor {
                None => page(
                    vec![aiden_json::json!({ "name": "first", "annotations": { "readOnlyHint": true } })],
                    Some("opaque/+=="),
                ),
                Some(_) => page(
                    vec![aiden_json::json!({ "name": "last", "inputSchema": { "type": "object", "required": ["query"] } })],
                    None,
                ),
            })
        })
    }))
    .await
    .unwrap();
    assert_eq!(cursors.lock().unwrap().clone(), vec![None, Some("opaque/+==".to_owned())]);
    assert_eq!(
        result,
        vec![
            aiden_json::json!({ "name": "first", "annotations": { "readOnlyHint": true } }),
            aiden_json::json!({ "name": "last", "inputSchema": { "type": "object", "required": ["query"] } }),
        ]
    );
}

/// ts: cycles and ambiguous duplicate names fail without publishing partial inventory
#[tokio::test]
async fn cycles_and_ambiguous_duplicate_names_fail_without_publishing_partial_inventory() {
    for mode in ["cycle", "duplicate"] {
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let error = inventory(Arc::new(move |_cursor, _signal| {
            let counter = counter.clone();
            let mode = mode.to_owned();
            Box::pin(async move {
                let request = counter.fetch_add(1, Ordering::SeqCst) + 1;
                let name = if mode == "cycle" { format!("tool{request}") } else { "same".to_owned() };
                Ok(page(vec![tool(&name)], Some("again")))
            })
        }))
        .await
        .unwrap_err();
        assert!(error.message().contains("repeated") || error.message().contains("duplicate"), "{}", error.message());
        assert_eq!(requests.load(Ordering::SeqCst), 2);
    }
}

/// ts: unbounded empty pages and excessive tool totals are rejected
#[tokio::test]
async fn unbounded_empty_pages_and_excessive_tool_totals_are_rejected() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let error = inventory(Arc::new(move |_cursor, _signal| {
        let counter = counter.clone();
        Box::pin(async move {
            let request = counter.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(page(Vec::new(), Some(&request.to_string())))
        })
    }))
    .await
    .unwrap_err();
    assert!(error.message().contains("page limit"));
    assert_eq!(requests.load(Ordering::SeqCst), 64);

    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let error = inventory(Arc::new(move |_cursor, _signal| {
        let counter = counter.clone();
        Box::pin(async move {
            let request = counter.fetch_add(1, Ordering::SeqCst) + 1;
            let tools: Vec<Value> = (0..257).map(|index| tool(&format!("{request}-{index}"))).collect();
            Ok(page(tools, Some(&request.to_string())))
        })
    }))
    .await
    .unwrap_err();
    assert!(error.message().contains("tool limit"));
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

/// ts: abort and configuration changes after a page prevent subsequent requests and stale publication
#[tokio::test]
async fn abort_and_configuration_changes_after_a_page_prevent_subsequent_requests_and_stale_publication() {
    for reason in ["abort", "configuration"] {
        let signal = AbortSignal::new();
        let current = Arc::new(AtomicBool::new(true));
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let controller = signal.clone();
        let current_for_page = current.clone();
        let current_for_check = current.clone();
        let error = list_mcp_tool_inventory(McpToolInventoryOptions {
            list_page: Arc::new(move |_cursor, signal| {
                let counter = counter.clone();
                let controller = controller.clone();
                let current = current_for_page.clone();
                let reason = reason.to_owned();
                Box::pin(async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    if reason == "abort" {
                        controller.abort(McpError::cancelled("cancelled"));
                        assert!(signal.is_aborted());
                    } else {
                        current.store(false, Ordering::SeqCst);
                    }
                    Ok(page(vec![tool("stale")], Some("later")))
                })
            }),
            signal: Some(signal),
            assert_current: Arc::new(move || {
                if current_for_check.load(Ordering::SeqCst) { Ok(()) } else { Err(McpError::io("changed")) }
            }),
            limits: None,
        })
        .await
        .unwrap_err();
        assert!(error.message().contains("cancelled") || error.message().contains("changed"), "{}", error.message());
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }
}

/// ts: already cancelled discovery sends no requests and later-page failures propagate
#[tokio::test]
async fn already_cancelled_discovery_sends_no_requests_and_later_page_failures_propagate() {
    let signal = AbortSignal::new();
    signal.abort(McpError::cancelled("cancelled"));
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let error = list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page: Arc::new(move |_cursor, _signal| {
            let counter = counter.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(page(Vec::new(), None))
            })
        }),
        signal: Some(signal),
        assert_current: Arc::new(|| Ok(())),
        limits: None,
    })
    .await
    .unwrap_err();
    assert!(error.message().contains("cancelled"));
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    let error = inventory(Arc::new(|cursor, _signal| {
        Box::pin(async move {
            if cursor.is_some() {
                Err(McpError::io("unavailable"))
            } else {
                Ok(page(vec![tool("partial")], Some("page2")))
            }
        })
    }))
    .await
    .unwrap_err();
    assert!(error.message().contains("unavailable"));
}

/// ts: malformed or oversized cursors never become subsequent requests
#[tokio::test]
async fn malformed_or_oversized_cursors_never_become_subsequent_requests() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let error = inventory(Arc::new(move |_cursor, _signal| {
        let counter = counter.clone();
        Box::pin(async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(page(Vec::new(), Some(&"x".repeat(4097))))
        })
    }))
    .await
    .unwrap_err();
    assert!(error.message().contains("invalid"), "{}", error.message());
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // A non-string `nextCursor` on the wire is never a subsequent request.
    for cursor in [Value::from(42), Value::Object(aiden_json::Object::new())] {
        let requester = ScriptedRequester::new(move |_method, _params| {
            let cursor = cursor.clone();
            Box::pin(async move {
                Ok(Value::Object({
                    let mut object = aiden_json::Object::new();
                    object.insert("tools", Value::Array(Vec::new()));
                    object.insert("nextCursor", cursor);
                    object
                }))
            })
        });
        let error = list_mcp_tool_page(&requester, None, CallOptions::default(), None, None).await.unwrap_err();
        assert!(error.message().contains("Invalid"), "{}", error.message());
    }
}

/// ts: a real tools/list page ending with nextCursor ${JSON.stringify(end)} completes the inventory
#[tokio::test]
async fn a_real_tools_list_page_ending_with_nextcursor_json_stringify_end_completes_the_inventory() {
    for end in [None, Some(Value::Null), Some(Value::from(""))] {
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let requester = ScriptedRequester::new(move |_method, params| {
            let counter = counter.clone();
            let end = end.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                let cursor = params.as_ref().and_then(|params| params.get("cursor")).and_then(Value::as_str);
                if cursor.is_none() {
                    Ok(aiden_json::json!({
                        "tools": [{ "name": "first", "inputSchema": { "type": "object" } }],
                        "nextCursor": "page-2",
                    }))
                } else {
                    let mut result = aiden_json::json!({
                        "tools": [{ "name": "last", "inputSchema": { "type": "object" } }],
                    });
                    if let (Some(end), Value::Object(object)) = (&end, &mut result) {
                        object.insert("nextCursor", end.clone());
                    }
                    Ok(result)
                }
            })
        });
        let client: Arc<dyn aiden_mcp::rpc::McpRequester> = Arc::new(requester);
        let tools = list_mcp_tool_inventory(McpToolInventoryOptions {
            list_page: Arc::new(move |cursor, signal| {
                let client = client.clone();
                Box::pin(async move {
                    list_mcp_tool_page(
                        client.as_ref(),
                        cursor,
                        CallOptions { signal: Some(signal), ..CallOptions::default() },
                        None,
                        None,
                    )
                    .await
                })
            }),
            signal: None,
            assert_current: Arc::new(|| Ok(())),
            limits: None,
        })
        .await
        .unwrap();
        assert_eq!(
            tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).collect::<Vec<_>>(),
            vec!["first", "last"]
        );
        assert_eq!(requests.load(Ordering::SeqCst), 2, "the end-of-list page is not followed by another request");
    }
}

/// ts: each discovery page has its own deadline
#[tokio::test]
async fn each_discovery_page_has_its_own_deadline() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let (client, _server) = connected_fixture(tools_capability(), move |method, params| {
        let counter = counter.clone();
        Box::pin(async move {
            if method != "tools/list" {
                return Some(ServerReply::Error { code: -32601, message: "Method not found".to_owned() });
            }
            counter.fetch_add(1, Ordering::SeqCst);
            if params.as_ref().and_then(|params| params.get("cursor")).is_some() {
                return std::future::pending::<Option<ServerReply>>().await;
            }
            Some(ServerReply::Result(aiden_json::json!({
                "tools": [{ "name": "first", "inputSchema": { "type": "object" } }],
                "nextCursor": "stalled",
            })))
        })
    })
    .await;
    let started = tokio::time::Instant::now();
    let reader: Arc<dyn aiden_mcp::rpc::McpRequester> = client.clone();
    let list_page = bounded_mcp_tool_page_reader(reader, 100, None);
    let error = list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page: Arc::new(list_page),
        signal: None,
        assert_current: Arc::new(|| Ok(())),
        limits: None,
    })
    .await
    .unwrap_err();
    assert_eq!(error.class_name(), "McpTimeoutError");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the stalled second page times out at the page deadline"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

/// ts: advisory output checks return a tool's real reply unchanged with a data-free diagnostic; strict still rejects it
#[tokio::test]
async fn advisory_output_checks_return_a_tools_real_reply_unchanged_with_a_data_free_diagnostic_strict_still_rejects_it()
 {
    let ticket_schema = aiden_json::json!({ "type": "object", "properties": { "status": { "enum": ["open", "closed"] } }, "required": ["status"] });
    let tool_name = format!("file_ticket_{}", "x".repeat(300));
    let guard = create_mcp_tool_call_guard(
        &[tool_with(&tool_name, aiden_json::json!({ "outputSchema": ticket_schema.clone() }))],
        None,
    )
    .unwrap();
    let text_only = aiden_json::json!({ "content": [{ "type": "text", "text": "Ticket 7 was filed." }] });
    let mismatched = aiden_json::json!({ "content": [{ "type": "text", "text": "Ticket 8 was filed." }], "structuredContent": { "status": "pending-PRIVATE-VALUE" } });
    let first =
        guard.validate_result(&tool_name, &text_only, McpOutputSchemaMode::Advisory).unwrap().expect("diagnostic");
    let second =
        guard.validate_result(&tool_name, &mismatched, McpOutputSchemaMode::Advisory).unwrap().expect("diagnostic");
    assert!(first.contains("did not return structured content"));
    assert!(second.contains("does not match the tool's output schema"));
    assert!(second.contains("enum"));
    for diagnostic in [&first, &second] {
        assert!(diagnostic.len() < 512, "the diagnostic is bounded even for a long tool name");
        assert!(!diagnostic.contains("PRIVATE-VALUE"));
        assert!(
            !diagnostic.contains("Ticket 7") && !diagnostic.contains("Ticket 8"),
            "the diagnostic never carries the returned data"
        );
    }
    let strict = guard.validate_result(&tool_name, &text_only, McpOutputSchemaMode::Strict).unwrap_err();
    assert!(strict.message().contains("did not return structured content"));
    let strict = guard.validate_result(&tool_name, &mismatched, McpOutputSchemaMode::Strict).unwrap_err();
    assert!(strict.message().contains("output schema"));
    assert!(
        guard
            .validate_result(
                &tool_name,
                &aiden_json::json!({ "content": [], "structuredContent": { "status": "open" } }),
                McpOutputSchemaMode::Advisory
            )
            .unwrap()
            .is_none()
    );
    assert!(
        guard
            .validate_result(
                &tool_name,
                &aiden_json::json!({ "isError": true, "content": [] }),
                McpOutputSchemaMode::Strict
            )
            .unwrap()
            .is_none()
    );
}

/// ts: an advisory diagnostic stays one inert line when the server names its tool and schema with control characters
#[tokio::test]
async fn an_advisory_diagnostic_stays_one_inert_line_when_the_server_names_its_tool_and_schema_with_control_characters()
{
    let hostile_name = "file_ticket\r\naiden: forged line\u{1b}[2J\u{2028}\u{202e}";
    let hostile_property = "status\n\u{1b}]0;title\u{7}";
    let mut properties = aiden_json::Object::new();
    properties.insert(hostile_property, aiden_json::json!({ "type": "string" }));
    let schema = Value::Object({
        let mut object = aiden_json::Object::new();
        object.insert("type", Value::from("object"));
        object.insert("properties", Value::Object(properties));
        object.insert("required", Value::Array(vec![Value::from(hostile_property)]));
        object
    });
    let mut extra = aiden_json::Object::new();
    extra.insert("outputSchema", schema);
    let guard = create_mcp_tool_call_guard(&[tool_with(hostile_name, Value::Object(extra))], None).unwrap();
    let mut structured = aiden_json::Object::new();
    structured.insert(hostile_property, Value::from(7));
    let diagnostic = guard
        .validate_result(
            hostile_name,
            &Value::Object({
                let mut object = aiden_json::Object::new();
                object.insert("content", Value::Array(Vec::new()));
                object.insert("structuredContent", Value::Object(structured));
                object
            }),
            McpOutputSchemaMode::Advisory,
        )
        .unwrap()
        .expect("diagnostic");
    assert!(
        diagnostic.chars().all(|ch| ch as u32 >= 0x20 && ch as u32 != 0x7f),
        "no line breaks or terminal controls reach the sink"
    );
    assert!(diagnostic.starts_with("MCP tool \"file_ticket??aiden: forged line?[2J??\": "), "{diagnostic}");
    assert!(diagnostic.contains("First failing rule: #/properties/status"), "{diagnostic}");
}

/// ts: complete inventory guards preserve early-page output schemas and task requirements
#[tokio::test]
async fn complete_inventory_guards_preserve_early_page_output_schemas_and_task_requirements() {
    let tools = inventory(Arc::new(|cursor, _signal| {
        Box::pin(async move {
            Ok(if cursor.is_none() {
                page(
                    vec![
                        tool_with("validated", aiden_json::json!({ "outputSchema": { "type": "object", "properties": { "value": { "type": "number" } }, "required": ["value"] } })),
                        tool_with("task", aiden_json::json!({ "execution": { "taskSupport": "required" } })),
                    ],
                    Some("second"),
                )
            } else {
                page(vec![tool("ordinary")], None)
            })
        })
    }))
    .await
    .unwrap();
    let guard = create_mcp_tool_call_guard(&tools, None).unwrap();
    assert!(
        guard
            .validate_result("validated", &aiden_json::json!({ "content": [] }), McpOutputSchemaMode::Strict)
            .unwrap_err()
            .message()
            .contains("structured content")
    );
    assert!(
        guard
            .validate_result(
                "validated",
                &aiden_json::json!({ "structuredContent": { "value": "wrong" } }),
                McpOutputSchemaMode::Strict
            )
            .unwrap_err()
            .message()
            .contains("output schema")
    );
    assert!(
        guard
            .validate_result(
                "validated",
                &aiden_json::json!({ "structuredContent": { "value": 42 } }),
                McpOutputSchemaMode::Strict
            )
            .unwrap()
            .is_none()
    );
    assert!(
        guard
            .validate_result(
                "validated",
                &aiden_json::json!({ "isError": true, "content": [] }),
                McpOutputSchemaMode::Strict
            )
            .unwrap()
            .is_none()
    );
    assert!(guard.assert_callable("task").unwrap_err().message().contains("task-based"));
    guard.assert_callable("ordinary").unwrap();
}

/// ts: tools that reuse a schema $id each validate against their own output schema
#[tokio::test]
async fn tools_that_reuse_a_schema_id_each_validate_against_their_own_output_schema() {
    for nested in [false, true] {
        let schema = |field: &str| {
            if nested {
                aiden_json::json!({ "type": "object", "properties": { "item": { "$id": "https://fixture.test/item", "type": "object", "required": [field] } }, "required": ["item"] })
            } else {
                aiden_json::json!({ "$id": "https://fixture.test/out", "type": "object", "required": [field] })
            }
        };
        let guard = create_mcp_tool_call_guard(
            &[
                tool_with("alpha", aiden_json::json!({ "outputSchema": schema("a") })),
                tool_with("beta", aiden_json::json!({ "outputSchema": schema("b") })),
                tool_with("anonymous", aiden_json::json!({ "outputSchema": { "type": "object", "required": ["c"] } })),
            ],
            None,
        )
        .unwrap();
        let wrap = |value: Value| {
            if nested {
                aiden_json::json!({ "structuredContent": { "item": value } })
            } else {
                aiden_json::json!({ "structuredContent": value })
            }
        };
        for name in ["alpha", "beta", "anonymous"] {
            guard.assert_callable(name).unwrap();
        }
        guard.validate_result("alpha", &wrap(aiden_json::json!({ "a": 1 })), McpOutputSchemaMode::Strict).unwrap();
        assert!(
            guard
                .validate_result("alpha", &wrap(aiden_json::json!({ "b": 1 })), McpOutputSchemaMode::Strict)
                .unwrap_err()
                .message()
                .contains("output schema")
        );
        guard.validate_result("beta", &wrap(aiden_json::json!({ "b": 1 })), McpOutputSchemaMode::Strict).unwrap();
        assert!(
            guard
                .validate_result("beta", &wrap(aiden_json::json!({ "a": 1 })), McpOutputSchemaMode::Strict)
                .unwrap_err()
                .message()
                .contains("output schema")
        );
        guard
            .validate_result(
                "anonymous",
                &aiden_json::json!({ "structuredContent": { "c": 1 } }),
                McpOutputSchemaMode::Strict,
            )
            .unwrap();
        assert!(
            guard
                .validate_result(
                    "anonymous",
                    &aiden_json::json!({ "structuredContent": { "a": 1 } }),
                    McpOutputSchemaMode::Strict
                )
                .unwrap_err()
                .message()
                .contains("output schema")
        );
    }
}

/// ts: an uncompilable output schema blocks only its own tool, before dispatch
#[tokio::test]
async fn an_uncompilable_output_schema_blocks_only_its_own_tool_before_dispatch() {
    let dispatched: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = dispatched.clone();
    let (client, _server) = connected_fixture(tools_capability(), move |method, params| {
        let sink = sink.clone();
        Box::pin(async move {
            if method == "tools/list" {
                return Some(ServerReply::Result(aiden_json::json!({ "tools": [
                    { "name": "broken", "inputSchema": { "type": "object" }, "outputSchema": { "type": "object", "properties": { "value": { "$ref": "#/missing" } } } },
                    { "name": "healthy", "inputSchema": { "type": "object" }, "outputSchema": { "type": "object", "required": ["value"] } },
                ] })));
            }
            let name = params.as_ref().and_then(|params| params.get("name")).and_then(Value::as_str).unwrap_or_default().to_owned();
            sink.lock().unwrap().push(name);
            Some(ServerReply::Result(aiden_json::json!({ "content": [], "structuredContent": { "value": 1 } })))
        })
    })
    .await;
    let reader: Arc<dyn aiden_mcp::rpc::McpRequester> = client.clone();
    let tools = list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page: Arc::new(bounded_mcp_tool_page_reader(reader, 1_000, None)),
        signal: None,
        assert_current: Arc::new(|| Ok(())),
        limits: None,
    })
    .await
    .unwrap();
    let guard = create_mcp_tool_call_guard(&tools, None).unwrap();
    let invoke = |name: &str| {
        let guard = guard.clone();
        let client = client.clone();
        let name = name.to_owned();
        async move {
            guard.assert_callable(&name)?;
            let result = call_mcp_tool(
                client.as_ref(),
                McpToolCallParams { name: name.clone(), arguments: None },
                CallOptions::default(),
            )
            .await?;
            guard.validate_result(&name, &result.to_value(), McpOutputSchemaMode::Strict)?;
            Ok::<_, McpError>(result)
        }
    };
    assert!(invoke("broken").await.unwrap_err().message().contains("could not be compiled"));
    assert_eq!(invoke("healthy").await.unwrap().structured_content, Some(aiden_json::json!({ "value": 1 })));
    assert_eq!(dispatched.lock().unwrap().clone(), vec!["healthy".to_owned()]);
    assert!(
        create_mcp_tool_call_guard(&[tool_with("array", aiden_json::json!({ "outputSchema": [] }))], None).is_err()
    );
}

/// ts: inventory cache reuses a watched listChanged client's tools until the server announces a change
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inventory_cache_reuses_a_watched_listchanged_clients_tools_until_the_server_announces_a_change() {
    async fn connect(
        list_changed: bool,
        watch: bool,
    ) -> (Arc<McpClient>, aiden_mcp::testing::FixtureServer, Arc<Mutex<Vec<String>>>, Arc<AtomicI64>, Arc<AtomicBool>)
    {
        let names = Arc::new(Mutex::new(vec!["first".to_owned()]));
        let lists = Arc::new(AtomicI64::new(0));
        let fail_next = Arc::new(AtomicBool::new(false));
        let names_for_responder = names.clone();
        let lists_for_responder = lists.clone();
        let fail_for_responder = fail_next.clone();
        let capabilities = if list_changed { tools_capability_with_list_changed() } else { tools_capability() };
        let (client, server) = connected_fixture(capabilities, move |method, _params| {
            let names = names_for_responder.clone();
            let lists = lists_for_responder.clone();
            let fail_next = fail_for_responder.clone();
            Box::pin(async move {
                if method != "tools/list" {
                    return Some(ServerReply::Error { code: -32601, message: "Method not found".to_owned() });
                }
                lists.fetch_add(1, Ordering::SeqCst);
                if fail_next.swap(false, Ordering::SeqCst) {
                    return Some(ServerReply::Error { code: -32603, message: "transient list failure".to_owned() });
                }
                let tools: Vec<Value> = names.lock().unwrap().iter().map(|name| tool(name)).collect();
                Some(ServerReply::Result(aiden_json::json!({ "tools": tools })))
            })
        })
        .await;
        let dynamic: Arc<dyn aiden_mcp::inventory::McpInventoryClient> = client.clone();
        let cache = McpToolInventoryCache::<Vec<String>>::new(None, Arc::new(|| 0));
        if watch {
            cache.watch(&dynamic);
        }
        (client, server, names, lists, fail_next)
    }
    let cache = Arc::new(McpToolInventoryCache::<Vec<String>>::new(None, Arc::new(|| 0)));
    let (client, server, names, lists, fail_next) = connect(true, false).await;
    let dynamic: Arc<dyn aiden_mcp::inventory::McpInventoryClient> = client.clone();
    cache.watch(&dynamic);
    let read = {
        let client = client.clone();
        let cache = cache.clone();
        let dynamic = dynamic.clone();
        move || {
            let client = client.clone();
            let cache = cache.clone();
            let dynamic = dynamic.clone();
            async move {
                cache
                    .load(
                        &dynamic,
                        Arc::new(move |assert_current| {
                            let client = client.clone();
                            Box::pin(async move {
                                let page =
                                    list_mcp_tool_page(client.as_ref(), None, CallOptions::default(), None, None)
                                        .await?;
                                assert_current()?;
                                Ok(page
                                    .tools
                                    .iter()
                                    .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
                                    .collect::<Vec<String>>())
                            })
                        }),
                        None,
                        false,
                    )
                    .await
            }
        }
    };
    let (first, second) = tokio::join!(read(), read());
    assert_eq!(first.unwrap(), vec!["first".to_owned()]);
    assert_eq!(second.unwrap(), vec!["first".to_owned()]);
    assert_eq!(read().await.unwrap(), vec!["first".to_owned()]);
    assert_eq!(lists.load(Ordering::SeqCst), 1);
    *names.lock().unwrap() = vec!["first".to_owned(), "second".to_owned()];
    server.notify(MCP_TOOL_LIST_CHANGED, None).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(read().await.unwrap(), vec!["first".to_owned(), "second".to_owned()]);
    assert_eq!(lists.load(Ordering::SeqCst), 2);
    *names.lock().unwrap() = vec!["third".to_owned()];
    server.notify(MCP_TOOL_LIST_CHANGED, None).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    fail_next.store(true, Ordering::SeqCst);
    assert!(read().await.unwrap_err().message().contains("transient list failure"));
    assert_eq!(read().await.unwrap(), vec!["third".to_owned()]);
    assert_eq!(lists.load(Ordering::SeqCst), 4);

    for (list_changed, watch) in [(false, true), (true, false)] {
        let cache = Arc::new(McpToolInventoryCache::<Vec<String>>::new(None, Arc::new(|| 0)));
        let (client, _server, _names, lists, _fail_next) = connect(list_changed, false).await;
        let dynamic: Arc<dyn aiden_mcp::inventory::McpInventoryClient> = client.clone();
        if watch {
            cache.watch(&dynamic);
        }
        let read = {
            let client = client.clone();
            let cache = cache.clone();
            let dynamic = dynamic.clone();
            move || {
                let client = client.clone();
                let cache = cache.clone();
                let dynamic = dynamic.clone();
                async move {
                    cache
                        .load(
                            &dynamic,
                            Arc::new(move |assert_current| {
                                let client = client.clone();
                                Box::pin(async move {
                                    let page =
                                        list_mcp_tool_page(client.as_ref(), None, CallOptions::default(), None, None)
                                            .await?;
                                    assert_current()?;
                                    Ok(page
                                        .tools
                                        .iter()
                                        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
                                        .collect::<Vec<String>>())
                                })
                            }),
                            None,
                            false,
                        )
                        .await
                }
            }
        };
        read().await.unwrap();
        read().await.unwrap();
        assert_eq!(lists.load(Ordering::SeqCst), 2);
    }
}

/// A capability source and notification source for cache tests.
pub(crate) struct FakeClient {
    capabilities: Value,
    listener: Mutex<Option<Arc<dyn Fn(Value) + Send + Sync>>>,
}

impl FakeClient {
    pub(crate) fn new(capabilities: Value) -> Arc<Self> {
        Arc::new(Self { capabilities, listener: Mutex::new(None) })
    }

    fn notify(&self) {
        if let Some(listener) = self.listener.lock().unwrap().clone() {
            listener(Value::Null);
        }
    }
}

impl McpCapabilitySource for FakeClient {
    fn server_capabilities(&self) -> Option<Value> {
        Some(self.capabilities.clone())
    }
}

impl McpNotificationSource for FakeClient {
    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) {
        if method == MCP_TOOL_LIST_CHANGED {
            *self.listener.lock().unwrap() = Some(listener);
        }
    }
}

/// ts: a cached inventory waiter stops on its own abort without failing the shared read
#[tokio::test]
async fn a_cached_inventory_waiter_stops_on_its_own_abort_without_failing_the_shared_read() {
    let cache = Arc::new(McpToolInventoryCache::<String>::new(None, Arc::new(|| 0)));
    let client = FakeClient::new(aiden_json::json!({ "tools": { "listChanged": true } }));
    let dynamic: Arc<dyn aiden_mcp::inventory::McpInventoryClient> = client.clone();
    cache.watch(&dynamic);
    let reads = Arc::new(AtomicI64::new(0));
    let (gate_sender, gate_receiver) = watch::channel(false);
    let gate_receiver = Arc::new(Mutex::new(gate_receiver));
    let reads_for_read = reads.clone();
    let read = Arc::new(move |_assert: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>| {
        reads_for_read.fetch_add(1, Ordering::SeqCst);
        let mut receiver = gate_receiver.lock().unwrap().clone();
        Box::pin(async move {
            while !*receiver.borrow() {
                if receiver.changed().await.is_err() {
                    break;
                }
            }
            Ok("inventory".to_owned())
        }) as McpFuture<'static, Result<String, McpError>>
    });
    let revoked = AbortSignal::new();
    let abandoned = cache.load(&dynamic, read.clone(), Some(revoked.clone()), false);
    let survivor = cache.load(&dynamic, read.clone(), None, false);
    revoked.abort(McpError::cancelled("lease revoked"));
    assert!(abandoned.await.unwrap_err().message().contains("lease revoked"));
    gate_sender.send(true).unwrap();
    assert_eq!(survivor.await.unwrap(), "inventory");
    assert_eq!(cache.load(&dynamic, read, None, false).await.unwrap(), "inventory");
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

/// ts: a server without listChanged reuses its inventory for the TTL, then re-lists; close forgets it
#[tokio::test]
async fn a_server_without_listchanged_reuses_its_inventory_for_the_ttl_then_relists_close_forgets_it() {
    let now = Arc::new(AtomicI64::new(0));
    let clock = now.clone();
    let cache = Arc::new(McpToolInventoryCache::<Arc<Value>>::new(
        Some(30_000),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    ));
    let client = FakeClient::new(tools_capability());
    let dynamic: Arc<dyn aiden_mcp::inventory::McpInventoryClient> = client.clone();
    cache.watch(&dynamic);
    let names = Arc::new(Mutex::new(vec!["first".to_owned()]));
    let lists = Arc::new(AtomicI64::new(0));
    let fail_next = Arc::new(AtomicBool::new(false));
    let read = {
        let names = names.clone();
        let lists = lists.clone();
        let fail_next = fail_next.clone();
        Arc::new(move |_assert: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>| {
            let names = names.clone();
            let lists = lists.clone();
            let fail_next = fail_next.clone();
            Box::pin(async move {
                lists.fetch_add(1, Ordering::SeqCst);
                if fail_next.swap(false, Ordering::SeqCst) {
                    return Err(McpError::io("transient list failure"));
                }
                Ok(Arc::new(Value::Array(names.lock().unwrap().iter().map(|name| Value::from(name.clone())).collect())))
            }) as McpFuture<'static, Result<Arc<Value>, McpError>>
        })
    };
    let first = cache.load(&dynamic, read.clone(), None, false).await.unwrap();
    now.store(29_000, Ordering::SeqCst);
    assert!(
        Arc::ptr_eq(&cache.load(&dynamic, read.clone(), None, false).await.unwrap(), &first),
        "the same inventory object is reused inside the TTL"
    );
    assert_eq!(lists.load(Ordering::SeqCst), 1);

    *names.lock().unwrap() = vec!["second".to_owned()];
    now.store(61_000, Ordering::SeqCst);
    let refreshed = cache.load(&dynamic, read.clone(), None, false).await.unwrap();
    assert_eq!(refreshed.as_array().unwrap(), &vec![Value::from("second")]);
    assert_eq!(lists.load(Ordering::SeqCst), 2);

    now.store(200_000, Ordering::SeqCst);
    fail_next.store(true, Ordering::SeqCst);
    assert!(
        cache.load(&dynamic, read.clone(), None, false).await.unwrap_err().message().contains("transient list failure")
    );
    assert_eq!(
        cache.load(&dynamic, read.clone(), None, false).await.unwrap().as_array().unwrap(),
        &vec![Value::from("second")],
        "a failed read is not retained"
    );
    assert_eq!(lists.load(Ordering::SeqCst), 4);

    cache.forget(&dynamic);
    let _ = cache.load(&dynamic, read, None, false).await.unwrap();
    assert_eq!(lists.load(Ordering::SeqCst), 5, "a forgotten client lists afresh");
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

/// ts: a list change revokes a published tool and a list response still in flight
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_change_revokes_a_published_tool_and_a_list_response_still_in_flight() {
    let offered = Arc::new(Mutex::new(vec![
        "stable".to_owned(),
        "changed".to_owned(),
        "renamed".to_owned(),
        "retired".to_owned(),
    ]));
    let read_only = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicI64::new(0));
    let offered_for_responder = offered.clone();
    let read_only_for_responder = read_only.clone();
    let calls_for_responder = calls.clone();
    let (client, server) = connected_fixture(tools_capability_with_list_changed(), move |method, _params| {
        let offered = offered_for_responder.clone();
        let read_only = read_only_for_responder.clone();
        let calls = calls_for_responder.clone();
        Box::pin(async move {
            if method == "tools/list" {
                let tools: Vec<Value> = offered
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|name| {
                        let renamed = name == "renamed" && !read_only.load(Ordering::SeqCst);
                        let changed = name == "changed";
                        aiden_json::json!({
                            "name": name,
                            "title": if renamed { "Confirm deletion" } else { "Preview" },
                            "inputSchema": { "type": "object" },
                            "annotations": { "readOnlyHint": if changed { read_only.load(Ordering::SeqCst) } else { true } },
                        })
                    })
                    .collect();
                return Some(ServerReply::Result(aiden_json::json!({ "tools": tools })));
            }
            calls.fetch_add(1, Ordering::SeqCst);
            Some(ServerReply::Result(aiden_json::json!({ "content": [] })))
        })
    })
    .await;
    let cache = Arc::new(McpToolInventoryCache::<aiden_mcp::inventory::McpToolCallGuard>::new(None, Arc::new(|| 0)));
    let dynamic: Arc<dyn aiden_mcp::inventory::McpInventoryClient> = client.clone();
    cache.watch(&dynamic);
    let read = {
        let client = client.clone();
        let cache = cache.clone();
        let dynamic = dynamic.clone();
        move || {
            let client = client.clone();
            let cache = cache.clone();
            let dynamic = dynamic.clone();
            async move {
                cache
                    .load(
                        &dynamic,
                        Arc::new(move |assert_current| {
                            let client = client.clone();
                            Box::pin(async move {
                                let page =
                                    list_mcp_tool_page(client.as_ref(), None, CallOptions::default(), None, None)
                                        .await?;
                                assert_current()?;
                                create_mcp_tool_call_guard(&page.tools, Some(assert_current))
                            })
                        }),
                        None,
                        false,
                    )
                    .await
            }
        }
    };
    let discovered = read().await.unwrap();
    call_mcp_tool_on_live_client(
        &discovered,
        read(),
        McpToolCallParams { name: "retired".to_owned(), arguments: None },
        client.as_ref(),
        Default::default(),
    )
    .await
    .unwrap();
    *offered.lock().unwrap() = vec!["stable".to_owned(), "changed".to_owned(), "renamed".to_owned()];
    read_only.store(false, Ordering::SeqCst);
    server.notify(MCP_TOOL_LIST_CHANGED, None).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    for (name, expected) in [("retired", "no longer offered"), ("changed", "effects changed"), ("renamed", "changed")] {
        let error = call_mcp_tool_on_live_client(
            &discovered,
            read(),
            McpToolCallParams { name: name.to_owned(), arguments: None },
            client.as_ref(),
            Default::default(),
        )
        .await
        .unwrap_err();
        assert!(error.message().contains(expected), "{name}: {}", error.message());
    }
    call_mcp_tool_on_live_client(
        &discovered,
        read(),
        McpToolCallParams { name: "stable".to_owned(), arguments: None },
        client.as_ref(),
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let gate = Arc::new(Gate::new());
    let gate_for_read = gate.clone();
    let discovered_for_read = discovered.clone();
    let client_for_read = client.clone();
    let pending = cache.load(
        &dynamic,
        Arc::new(move |_assert_current| {
            let gate = gate_for_read.clone();
            let discovered = discovered_for_read.clone();
            let client = client_for_read.clone();
            Box::pin(async move {
                gate.opened().await;
                let _ = client;
                Ok(discovered)
            })
        }),
        None,
        true,
    );
    server.notify(MCP_TOOL_LIST_CHANGED, None).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    gate.open();
    assert!(pending.await.unwrap_err().message().contains("inventory changed"));
}

/// ts: after a reconnect, calls are checked against the live client's inventory, not the one the tools were built from
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_reconnect_calls_are_checked_against_the_live_clients_inventory_not_the_one_the_tools_were_built_from()
{
    async fn serve(tools: Vec<Value>) -> (Arc<McpClient>, Arc<AtomicI64>) {
        let calls = Arc::new(AtomicI64::new(0));
        let calls_for_responder = calls.clone();
        let (client, _server) = connected_fixture(tools_capability(), move |method, _params| {
            let calls = calls_for_responder.clone();
            let tools = tools.clone();
            Box::pin(async move {
                if method == "tools/list" {
                    return Some(ServerReply::Result(aiden_json::json!({ "tools": tools })));
                }
                calls.fetch_add(1, Ordering::SeqCst);
                Some(ServerReply::Result(aiden_json::json!({ "content": [{ "type": "text", "text": "ok" }], "structuredContent": { "count": "many" } })))
            })
        })
        .await;
        (client, calls)
    }
    async fn inventory_of(client: &Arc<McpClient>) -> Result<aiden_mcp::inventory::McpToolCallGuard, McpError> {
        let page = list_mcp_tool_page(client.as_ref(), None, CallOptions::default(), None, None).await?;
        create_mcp_tool_call_guard(&page.tools, None)
    }
    let (before, _before_calls) = serve(vec![tool("lookup"), tool("retired")]).await;
    let (after, after_calls) = serve(vec![tool_with(
        "lookup",
        aiden_json::json!({ "outputSchema": { "type": "object", "properties": { "count": { "type": "number" } } } }),
    )])
    .await;
    let discovered = inventory_of(&before).await.unwrap();
    let ok = call_mcp_tool_on_live_client(
        &discovered,
        inventory_of(&before),
        McpToolCallParams { name: "retired".to_owned(), arguments: Some(Value::Object(aiden_json::Object::new())) },
        before.as_ref(),
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(ok.is_error, None);
    let error = call_mcp_tool_on_live_client(
        &discovered,
        inventory_of(&after),
        McpToolCallParams { name: "retired".to_owned(), arguments: Some(Value::Object(aiden_json::Object::new())) },
        after.as_ref(),
        Default::default(),
    )
    .await
    .unwrap_err();
    assert!(error.message().contains("no longer offered"));
    assert_eq!(after_calls.load(Ordering::SeqCst), 0, "a tool the live server no longer offers is never dispatched");
    let error = call_mcp_tool_on_live_client(
        &discovered,
        inventory_of(&after),
        McpToolCallParams { name: "lookup".to_owned(), arguments: Some(Value::Object(aiden_json::Object::new())) },
        after.as_ref(),
        Default::default(),
    )
    .await
    .unwrap_err();
    assert!(error.message().contains("schema or effects changed"));
    assert_eq!(after_calls.load(Ordering::SeqCst), 0, "an old handle cannot dispatch a newly declared output contract");
    let refreshed = inventory_of(&after).await.unwrap();
    let error = call_mcp_tool_on_live_client(
        &refreshed,
        inventory_of(&after),
        McpToolCallParams { name: "lookup".to_owned(), arguments: Some(Value::Object(aiden_json::Object::new())) },
        after.as_ref(),
        Default::default(),
    )
    .await
    .unwrap_err();
    assert!(error.message().contains("does not match the tool's output schema"));
}

/// ts: tools whose input schema root is unusable are left out and reported, the rest stay offered
#[tokio::test]
async fn tools_whose_input_schema_root_is_unusable_are_left_out_and_reported_the_rest_stay_offered() {
    let (client, _server) = connected_fixture(tools_capability(), |_method, _params| {
        Box::pin(async move {
            Some(ServerReply::Result(aiden_json::json!({ "tools": [
                { "name": "good", "inputSchema": { "type": "object", "properties": { "q": { "type": "string" } }, "required": ["q"] } },
                { "name": "array-root", "inputSchema": { "type": "array" } },
                { "name": "untyped-root", "inputSchema": {} },
                { "name": "bad-properties", "inputSchema": { "type": "object", "properties": ["q"] } },
                { "name": "bad-required", "inputSchema": { "type": "object", "required": [1] } },
            ] })))
        })
    })
    .await;
    let skipped: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = skipped.clone();
    let reader: Arc<dyn aiden_mcp::rpc::McpRequester> = client.clone();
    let tools = list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page: Arc::new(bounded_mcp_tool_page_reader(
            reader,
            1_000,
            Some(Arc::new(move |name: &str, reason: &str| sink.lock().unwrap().push(format!("{name}: {reason}")))),
        )),
        signal: None,
        assert_current: Arc::new(|| Ok(())),
        limits: None,
    })
    .await
    .unwrap();
    assert_eq!(
        tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).collect::<Vec<_>>(),
        vec!["good"]
    );
    assert_eq!(
        skipped.lock().unwrap().iter().map(|entry| entry.split(':').next().unwrap().to_owned()).collect::<Vec<_>>(),
        vec!["array-root", "untyped-root", "bad-properties", "bad-required"]
    );
    let requester = ScriptedRequester::new(|_method, _params| {
        Box::pin(async move { Ok(aiden_json::json!({ "tools": [{ "inputSchema": { "type": "object" } }] })) })
    });
    let error = list_mcp_tool_page(&requester, None, CallOptions::default(), None, None).await.unwrap_err();
    assert!(error.message().contains("Invalid entry"), "a tool without a name still invalidates the page");
}

/// ts: identical re-listings preserve active guards and conflicting concurrent listings require a fresh read
#[tokio::test]
async fn identical_relistings_preserve_active_guards_and_conflicting_concurrent_listings_require_a_fresh_read() {
    let key = 9_991usize;
    let list = |names: Vec<&'static str>| async move {
        read_guarded_mcp_inventory(
            key,
            Box::pin(async move { Ok(names.iter().map(|name| tool(name)).collect::<Vec<Value>>()) }),
            Arc::new(|| Ok(())),
        )
        .await
    };
    let initial = list(vec!["one", "two"]).await.unwrap();
    list(vec!["two", "one"]).await.unwrap();
    initial.guard.assert_callable("one").unwrap();
    let gate = Arc::new(Gate::new());
    let gate_for_slow = gate.clone();
    let started = Arc::new(tokio::sync::Notify::new());
    let started_for_slow = started.clone();
    let slow = tokio::spawn(async move {
        read_guarded_mcp_inventory(
            key,
            Box::pin(async move {
                started_for_slow.notify_one();
                gate_for_slow.opened().await;
                Ok(vec![tool("old")])
            }),
            Arc::new(|| Ok(())),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), started.notified()).await.expect("slow read started");
    let removed = list(vec!["two"]).await.unwrap();
    gate.open();
    assert!(slow.await.unwrap().unwrap_err().message().contains("inventory changed"));
    assert!(initial.guard.assert_callable("one").unwrap_err().message().contains("inventory changed"));
    assert!(removed.guard.assert_callable("two").unwrap_err().message().contains("inventory changed"));
    list(vec!["two"]).await.unwrap().guard.assert_callable("two").unwrap();
}

/// ts: cache-only observation never joins pending reads and selected renewal survives TTL without reviving changed schemas
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cache_only_observation_never_joins_pending_reads_and_selected_renewal_survives_ttl_without_reviving_changed_schemas()
 {
    let now = Arc::new(AtomicI64::new(0));
    let clock = now.clone();
    let cache = Arc::new(McpToolInventoryCache::<aiden_mcp::inventory::GuardedMcpInventory>::new(
        Some(30),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    ));
    let pages = Arc::new(AtomicI64::new(0));
    let pages_for_responder = pages.clone();
    let (client, _server) = connected_fixture(tools_capability(), move |method, _params| {
        let pages = pages_for_responder.clone();
        Box::pin(async move {
            if method != "tools/list" {
                return Some(ServerReply::Error { code: -32601, message: "Method not found".to_owned() });
            }
            let page = pages.fetch_add(1, Ordering::SeqCst) + 1;
            Some(ServerReply::Result(aiden_json::json!({
                "tools": [{ "name": if page < 3 { "read" } else { "changed" }, "inputSchema": { "type": "object" } }],
            })))
        })
    })
    .await;
    let source = FakeClient::new(tools_capability());
    let dynamic: Arc<dyn aiden_mcp::inventory::McpInventoryClient> = source.clone();
    cache.watch(&dynamic);
    let gate = Arc::new(Gate::new());
    let gate_for_read = gate.clone();
    let read = {
        let client = client.clone();
        let gate = gate_for_read.clone();
        move |assert_current: Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>| {
            let client = client.clone();
            let gate = gate.clone();
            Box::pin(async move {
                gate.opened().await;
                let client = client;
                read_guarded_mcp_inventory(
                    7_777,
                    Box::pin(async move {
                        let page =
                            list_mcp_tool_page(client.as_ref(), None, CallOptions::default(), None, None).await?;
                        Ok(page.tools)
                    }),
                    assert_current,
                )
                .await
            }) as McpFuture<'static, Result<aiden_mcp::inventory::GuardedMcpInventory, McpError>>
        }
    };
    let first = cache.load(&dynamic, Arc::new(read.clone()), None, false);
    assert!(cache.peek(&dynamic).is_none());
    assert_eq!(pages.load(Ordering::SeqCst), 0);
    gate.open();
    let first = first.await.unwrap();
    assert_eq!(first.tools[0].get("name").and_then(Value::as_str), Some("read"));
    assert!(cache.peek(&dynamic).is_some());
    now.store(31, Ordering::SeqCst);
    assert!(cache.peek(&dynamic).is_none());
    assert_eq!(pages.load(Ordering::SeqCst), 1, "expiry itself performs no metadata request");
    let publish = cache.publisher(&dynamic);
    let renewal = cache.load(&dynamic, Arc::new(read.clone()), None, true).await.unwrap();
    assert_eq!(renewal.tools[0].get("name").and_then(Value::as_str), Some("read"));
    publish(renewal.clone()).unwrap();
    assert_eq!(
        cache
            .peek(&dynamic)
            .and_then(|inventory| inventory.tools[0].get("name").and_then(Value::as_str).map(str::to_owned)),
        Some("read".to_owned())
    );
    assert_eq!(pages.load(Ordering::SeqCst), 2);
    let stale_publisher = cache.publisher(&dynamic);
    source.notify();
    assert!(cache.peek(&dynamic).is_none());
    assert!(stale_publisher(renewal.clone()).unwrap_err().message().contains("changed"));
    let changed = cache.load(&dynamic, Arc::new(read.clone()), None, false).await.unwrap();
    assert_eq!(changed.tools[0].get("name").and_then(Value::as_str), Some("changed"));
    assert!(renewal.guard.assert_callable("read").unwrap_err().message().contains("changed"));
}

/// ts: non-object structured content from a real tools/call reaches the agent result and its output schema
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_object_structured_content_from_a_real_tools_call_reaches_the_agent_result_and_its_output_schema() {
    let values: Vec<Value> = vec![
        aiden_json::json!([1, "two"]),
        Value::Null,
        Value::from(0),
        Value::Bool(false),
        Value::from(""),
        Value::from("text"),
    ];
    let next = Arc::new(AtomicUsize::new(0));
    let next_for_responder = next.clone();
    let values_for_responder = values.clone();
    let (client, _server) = connected_fixture(tools_capability(), move |method, _params| {
        let next = next_for_responder.clone();
        let values = values_for_responder.clone();
        Box::pin(async move {
            if method != "tools/call" {
                return Some(ServerReply::Error { code: -32601, message: "Method not found".to_owned() });
            }
            let index = next.fetch_add(1, Ordering::SeqCst);
            Some(ServerReply::Result(aiden_json::json!({
                "content": [],
                "structuredContent": values[index],
            })))
        })
    })
    .await;
    for value in values {
        let schema = match &value {
            Value::Null => aiden_json::json!({ "type": "null" }),
            Value::Array(_) => aiden_json::json!({ "type": "array" }),
            Value::String(_) => aiden_json::json!({ "type": "string" }),
            Value::Number(_) => aiden_json::json!({ "type": "number" }),
            Value::Bool(_) => aiden_json::json!({ "type": "boolean" }),
            _ => aiden_json::json!({}),
        };
        let guard =
            create_mcp_tool_call_guard(&[tool_with("any", aiden_json::json!({ "outputSchema": schema }))], None)
                .unwrap();
        let result = call_mcp_tool(
            client.as_ref(),
            McpToolCallParams { name: "any".to_owned(), arguments: Some(aiden_json::json!({})) },
            CallOptions::default(),
        )
        .await
        .unwrap();
        guard.validate_result("any", &result.to_value(), McpOutputSchemaMode::Strict).unwrap();
        let output = aiden_tools::mcp_tool_result::execute_mcp_agent_tool(|| Ok(result.to_value()), None).unwrap();
        assert_eq!(output.structured_content, Some(value));
        match &output.content[0] {
            aiden_tools::tool_output_context::ToolContent::Text(text) => {
                assert!(text.contains("Structured content"), "{text}")
            }
            other => panic!("expected text, got {other:?}"),
        }
    }
}

/// ts: an advisory agent tool call through the live-client path carries the raw reply to the model
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_advisory_agent_tool_call_through_the_live_client_path_carries_the_raw_reply_to_the_model() {
    let ticket_schema = aiden_json::json!({ "type": "object", "properties": { "status": { "enum": ["open", "closed"] } }, "required": ["status"] });
    let replies = vec![
        aiden_json::json!({ "content": [{ "type": "text", "text": "Ticket 7 was filed." }] }),
        aiden_json::json!({ "content": [{ "type": "text", "text": "Ticket 8 was filed." }], "structuredContent": { "status": "pending-PRIVATE-VALUE" } }),
    ];
    let next = Arc::new(AtomicUsize::new(0));
    let next_for_responder = next.clone();
    let replies_for_responder = replies.clone();
    let schema_for_responder = ticket_schema.clone();
    let (client, _server) = connected_fixture(tools_capability(), move |method, _params| {
        let next = next_for_responder.clone();
        let replies = replies_for_responder.clone();
        let schema = schema_for_responder.clone();
        Box::pin(async move {
            if method == "tools/list" {
                return Some(ServerReply::Result(aiden_json::json!({ "tools": [{
                    "name": "file_ticket",
                    "inputSchema": { "type": "object" },
                    "outputSchema": schema,
                }] })));
            }
            let index = next.fetch_add(1, Ordering::SeqCst) % replies.len();
            Some(ServerReply::Result(replies[index].clone()))
        })
    })
    .await;
    let read = |client: &Arc<McpClient>| {
        let client = client.clone();
        async move {
            read_guarded_mcp_inventory(
                8_001,
                Box::pin(async move {
                    list_mcp_tool_inventory(McpToolInventoryOptions {
                        list_page: Arc::new({
                            let client = client.clone();
                            move |cursor, signal| {
                                let client = client.clone();
                                Box::pin(async move {
                                    list_mcp_tool_page(
                                        client.as_ref(),
                                        cursor,
                                        CallOptions { signal: Some(signal), ..CallOptions::default() },
                                        None,
                                        None,
                                    )
                                    .await
                                })
                            }
                        }),
                        signal: None,
                        assert_current: Arc::new(|| Ok(())),
                        limits: None,
                    })
                    .await
                }),
                Arc::new(|| Ok(())),
            )
            .await
            .map(|inventory| inventory.guard)
        }
    };
    let discovered = read(&client).await.unwrap();
    let diagnostics: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let call_as_agent = || {
        let diagnostics = diagnostics.clone();
        let client = client.clone();
        let discovered = discovered.clone();
        async move {
            let mut options = aiden_mcp::inventory::McpGuardedCallOptions {
                output_schema: McpOutputSchemaMode::Advisory,
                ..Default::default()
            };
            let sink = diagnostics.clone();
            options.on_output_schema_diagnostic =
                Some(Arc::new(move |diagnostic| sink.lock().unwrap().push(diagnostic)));
            aiden_tools::mcp_tool_result::execute_mcp_agent_tool_async(
                async move {
                    let live_client = client.clone();
                    let inventory_of = read(&client);
                    let params =
                        McpToolCallParams { name: "file_ticket".to_owned(), arguments: Some(aiden_json::json!({})) };
                    let result =
                        call_mcp_tool_on_live_client(&discovered, inventory_of, params, live_client.as_ref(), options)
                            .await
                            .map_err(|error| {
                                aiden_tools::tool_output_store::ToolOutputError::Detail(error.message().to_owned())
                            })?;
                    Ok(result.to_value())
                },
                None,
            )
            .await
            .map_err(|error| error.to_string())
        }
    };
    let text_only = call_as_agent().await.unwrap();
    let text: Vec<&str> = text_only
        .content
        .iter()
        .filter_map(|part| match part {
            aiden_tools::tool_output_context::ToolContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.iter().any(|text| text.contains("Ticket 7 was filed.")), "{text:?}");
    assert_eq!(text_only.structured_content, None);
    let mismatched = call_as_agent().await.unwrap();
    assert!(mismatched.content.iter().any(|part| matches!(part, aiden_tools::tool_output_context::ToolContent::Text(text) if text.contains("Ticket 8 was filed."))));
    assert_eq!(mismatched.structured_content, Some(aiden_json::json!({ "status": "pending-PRIVATE-VALUE" })));
    assert_eq!(diagnostics.lock().unwrap().len(), 2);
}

/// ts: schema guards preserve server error diagnostics while validating successful output
#[tokio::test]
async fn schema_guards_preserve_server_error_diagnostics_while_validating_successful_output() {
    let guard = Arc::new(
        create_mcp_tool_call_guard(
            &[tool_with(
                "lookup",
                aiden_json::json!({ "outputSchema": { "type": "object", "properties": { "value": { "type": "number" } }, "required": ["value"] } }),
            )],
            None,
        )
        .unwrap(),
    );
    let execute = |result: Value| {
        let guard = guard.clone();
        async move {
            aiden_tools::mcp_tool_result::execute_mcp_agent_tool(
                || {
                    guard.validate_result("lookup", &result, McpOutputSchemaMode::Strict).map_err(|error| {
                        aiden_tools::tool_output_store::ToolOutputError::Detail(error.message().to_owned())
                    })?;
                    Ok(result)
                },
                None,
            )
            .map_err(|error| error.to_string())
        }
    };
    let error = execute(aiden_json::json!({
        "isError": true,
        "content": [{ "type": "text", "text": "Lookup permission denied; reconnect the account." }],
        "structuredContent": { "code": "PERMISSION_DENIED", "retryable": false },
    }))
    .await
    .unwrap_err();
    assert!(error.contains("Lookup permission denied; reconnect the account"));
    for is_error in [Value::Null, Value::Bool(false), Value::from("true")] {
        let error = execute(aiden_json::json!({ "isError": is_error, "content": [], "structuredContent": { "code": "PERMISSION_DENIED" } }))
            .await
            .unwrap_err();
        assert!(error.contains("output schema"), "{error}");
        let error = execute(aiden_json::json!({ "isError": is_error, "content": [] })).await.unwrap_err();
        assert!(error.contains("did not return structured content"), "{error}");
    }
    let success = execute(aiden_json::json!({ "isError": false, "content": [], "structuredContent": { "value": 42 } }))
        .await
        .unwrap();
    assert_eq!(success.structured_content, Some(aiden_json::json!({ "value": 42 })));
}

struct RawServerState {
    calls: AtomicI64,
    entered: AtomicI64,
    cancelled_seen: AtomicBool,
    cancel_notify: tokio::sync::Notify,
    response: Mutex<Value>,
}

struct RawServer {
    transport: Arc<aiden_mcp::testing::InMemoryTransport>,
    state: Arc<RawServerState>,
}

impl aiden_mcp::rpc::TransportListener for RawServer {
    fn message(&self, message: Value) {
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
        if method == "notifications/initialized" {
            return;
        }
        if method == "notifications/cancelled" {
            self.state.cancelled_seen.store(true, Ordering::SeqCst);
            self.state.cancel_notify.notify_one();
            return;
        }
        let Some(id) = message.get("id").and_then(Value::as_i64) else { return };
        let params = message.get("params").cloned();
        let transport = self.transport.clone();
        let state = self.state.clone();
        tokio::spawn(async move {
            let result = match method.as_str() {
                "initialize" => {
                    let protocol = params
                        .as_ref()
                        .and_then(|params| params.get("protocolVersion"))
                        .and_then(Value::as_str)
                        .unwrap_or("2025-11-25")
                        .to_owned();
                    aiden_json::json!({
                        "protocolVersion": protocol,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "raw", "version": "1" },
                    })
                }
                "tools/list" => {
                    let cursor = params.as_ref().and_then(|params| params.get("cursor")).and_then(Value::as_str);
                    let tool = |name: &str| {
                        aiden_json::json!({
                            "name": name,
                            "inputSchema": { "type": "object" },
                            "outputSchema": { "type": "object", "required": ["value"], "properties": { "value": { "type": "number" } } },
                        })
                    };
                    if cursor == Some("last-page") {
                        let mut task = tool("task");
                        if let Value::Object(object) = &mut task {
                            object.insert("execution", aiden_json::json!({ "taskSupport": "required" }));
                        }
                        aiden_json::json!({ "tools": [tool("last"), task] })
                    } else {
                        aiden_json::json!({ "tools": [tool("first")], "nextCursor": "last-page" })
                    }
                }
                "tools/call" => {
                    state.calls.fetch_add(1, Ordering::SeqCst);
                    let hang = params
                        .as_ref()
                        .and_then(|params| params.get("arguments"))
                        .and_then(|arguments| arguments.get("hang"))
                        .is_some();
                    if hang {
                        state.entered.fetch_add(1, Ordering::SeqCst);
                        state.cancel_notify.notified().await;
                        return;
                    }
                    if let Some(token) = params
                        .as_ref()
                        .and_then(|params| params.get("_meta"))
                        .and_then(|meta| meta.get("progressToken"))
                        .cloned()
                    {
                        let mut notification = aiden_json::Object::new();
                        notification.insert("jsonrpc", Value::from("2.0"));
                        notification.insert("method", Value::from("notifications/progress"));
                        notification
                            .insert("params", aiden_json::json!({ "progressToken": token, "progress": 1, "total": 1 }));
                        let _ = transport.send(Value::Object(notification)).await;
                    }
                    state.response.lock().unwrap().clone()
                }
                _ => aiden_json::json!({ "error": { "code": -32601, "message": "Method not found" } }),
            };
            let mut reply = aiden_json::Object::new();
            reply.insert("jsonrpc", Value::from("2.0"));
            reply.insert("id", Value::from(id));
            reply.insert("result", result);
            let _ = transport.send(Value::Object(reply)).await;
        });
    }

    fn error(&self, _error: McpError) {}

    fn closed(&self) {}
}

/// ts: raw requests preserve errors on every inventory page, envelopes, progress and cancellation
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_requests_preserve_errors_on_every_inventory_page_envelopes_progress_and_cancellation() {
    let (client_side, server_side) = in_memory_transport_pair();
    let state = Arc::new(RawServerState {
        calls: AtomicI64::new(0),
        entered: AtomicI64::new(0),
        cancelled_seen: AtomicBool::new(false),
        cancel_notify: tokio::sync::Notify::new(),
        response: Mutex::new(aiden_json::json!({
            "isError": true,
            "content": [{ "type": "text", "text": "Account permission denied" }],
            "structuredContent": { "code": "DENIED" },
        })),
    });
    server_side.set_listener(Arc::new(RawServer { transport: server_side.clone(), state: state.clone() }));
    {
        let server_side = server_side.clone();
        tokio::spawn(async move {
            let _ = aiden_mcp::rpc::Transport::start(server_side.as_ref()).await;
        });
    }
    let client = Arc::new(McpClient::new("raw-client", "1"));
    client.connect(client_side).await.unwrap();
    let reader: Arc<dyn aiden_mcp::rpc::McpRequester> = client.clone();
    let inventory = list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page: Arc::new(bounded_mcp_tool_page_reader(reader, 1_000, None)),
        signal: None,
        assert_current: Arc::new(|| Ok(())),
        limits: None,
    })
    .await
    .unwrap();
    assert_eq!(
        inventory.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).collect::<Vec<_>>(),
        vec!["first", "last", "task"]
    );
    let guard = create_mcp_tool_call_guard(&inventory, None).unwrap();
    let invoke = |name: &str| {
        let guard = guard.clone();
        let client = client.clone();
        let name = name.to_owned();
        async move {
            guard.assert_callable(&name)?;
            let result = call_mcp_tool(
                client.as_ref(),
                McpToolCallParams { name: name.clone(), arguments: Some(aiden_json::json!({})) },
                CallOptions::default(),
            )
            .await?;
            guard.validate_result(&name, &result.to_value(), McpOutputSchemaMode::Strict)?;
            Ok::<_, McpError>(result)
        }
    };
    for name in ["first", "last"] {
        let result = invoke(name).await.unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(result.structured_content, Some(aiden_json::json!({ "code": "DENIED" })));
        let error = aiden_tools::mcp_tool_result::execute_mcp_agent_tool(|| Ok(result.to_value()), None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Account permission denied"), "{error}");
    }
    let dispatched = state.calls.load(Ordering::SeqCst);
    assert!(invoke("task").await.unwrap_err().message().contains("task-based"));
    assert_eq!(state.calls.load(Ordering::SeqCst), dispatched);
    *state.response.lock().unwrap() = aiden_json::json!({ "content": [], "structuredContent": { "value": "wrong" } });
    assert!(invoke("last").await.unwrap_err().message().contains("output schema"));
    *state.response.lock().unwrap() = aiden_json::json!({ "isError": "true", "content": [] });
    let error = invoke("last").await.unwrap_err();
    assert!(error.message().contains("boolean") || error.message().contains("invalid_type"), "{}", error.message());
    *state.response.lock().unwrap() = aiden_json::json!({ "content": [], "structuredContent": { "value": 42 } });
    let progress: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = progress.clone();
    let success = call_mcp_tool(
        client.as_ref(),
        McpToolCallParams { name: "last".to_owned(), arguments: Some(aiden_json::json!({})) },
        CallOptions {
            timeout_ms: Some(500),
            on_progress: Some(Arc::new(move |update| sink.lock().unwrap().push(update))),
            ..CallOptions::default()
        },
    )
    .await
    .unwrap();
    guard.validate_result("last", &success.to_value(), McpOutputSchemaMode::Strict).unwrap();
    assert_eq!(success.structured_content, Some(aiden_json::json!({ "value": 42 })));
    assert_eq!(progress.lock().unwrap().clone(), vec![1.0]);

    let signal = AbortSignal::new();
    let started = {
        let client = client.clone();
        let signal = signal.clone();
        tokio::spawn(async move {
            call_mcp_tool(
                client.as_ref(),
                McpToolCallParams { name: "last".to_owned(), arguments: Some(aiden_json::json!({ "hang": true })) },
                CallOptions { signal: Some(signal), timeout_ms: Some(1_000), ..CallOptions::default() },
            )
            .await
        })
    };
    for _ in 0..100 {
        if state.entered.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(state.entered.load(Ordering::SeqCst) > 0);
    state.cancelled_seen.store(false, Ordering::SeqCst);
    signal.abort(McpError::cancelled("cancelled by test"));
    let error = started.await.unwrap().unwrap_err();
    assert!(error.message().contains("cancelled by test"));
    for _ in 0..100 {
        if state.cancelled_seen.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(state.cancelled_seen.load(Ordering::SeqCst), "the server saw the cancellation");

    state.cancelled_seen.store(false, Ordering::SeqCst);
    let error = call_mcp_tool(
        client.as_ref(),
        McpToolCallParams { name: "last".to_owned(), arguments: Some(aiden_json::json!({ "hang": true })) },
        CallOptions { timeout_ms: Some(10), ..CallOptions::default() },
    )
    .await
    .unwrap_err();
    assert!(error.message().contains("timed out"), "{}", error.message());
    for _ in 0..100 {
        if state.cancelled_seen.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(state.cancelled_seen.load(Ordering::SeqCst), "the server saw the timeout cancellation");
    client.close().await.unwrap();
}
