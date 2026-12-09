//! port-of: main/services/composio-service-tool.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_composio::service_tool::{
    ComposioRemoteTool, ComposioServiceAgentTool, ComposioServiceCallPort, ComposioToolAnnotations, ComposioToolResult,
    composio_live_tool_grant_facts, composio_service_call_requires_foreground, composio_service_status_tools,
    composio_service_tool_descriptor, custom_grant_admits_tool, is_composio_service_server,
    project_composio_service_inventory,
};
use aiden_mcp::identity::McpAgentToolIdentity;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_mcp::server::McpServer;
use serde_json::{Value, json};

fn composio_server() -> McpServer {
    let preset = get_mcp_preset("composio").expect("composio preset");
    server_from_preset(&preset, None, &McpPresetHost::current()).expect("server")
}

fn operation(name: &str, field: &str) -> ComposioRemoteTool {
    ComposioRemoteTool {
        name: name.into(),
        description: None,
        input_schema: Some(json!({
            "type": "object",
            "properties": { field: { "type": "string" } },
            "required": [field],
            "additionalProperties": false
        })),
        output_schema: Some(json!({
            "type": "object",
            "properties": { "answer": { "type": "string" } },
            "required": ["answer"],
            "additionalProperties": false
        })),
        annotations: Some(ComposioToolAnnotations {
            title: None,
            read_only_hint: Some(true),
            destructive_hint: None,
            idempotent_hint: None,
            open_world_hint: Some(true),
        }),
        execution: None,
    }
}

struct MockPort {
    tools: Vec<ComposioRemoteTool>,
    valid: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<String>>>,
    bad_output: bool,
}

impl ComposioServiceCallPort for MockPort {
    fn tools(&self) -> Vec<ComposioRemoteTool> {
        self.tools.clone()
    }
    fn call(&self, name: &str, args: &Value) -> Result<ComposioToolResult, String> {
        if !self.valid.load(Ordering::SeqCst) {
            return Err("Connection revoked.".into());
        }
        self.calls.lock().expect("lock").push(name.to_owned());
        if self.bad_output {
            return Ok(ComposioToolResult {
                content: vec![],
                structured_content: Some(json!({ "hidden": "not the advertised answer" })),
            });
        }
        let first_val =
            args.as_object().and_then(|m| m.values().next()).and_then(Value::as_str).unwrap_or("").to_owned();
        Ok(ComposioToolResult { content: vec![], structured_content: Some(json!({ "answer": first_val })) })
    }
}

struct Fixture {
    tool: ComposioServiceAgentTool,
    calls: Arc<Mutex<Vec<String>>>,
    current: Arc<Mutex<Vec<ComposioRemoteTool>>>,
    valid: Arc<AtomicBool>,
}

fn fixture() -> Fixture {
    let current = Arc::new(Mutex::new(vec![operation("COMPOSIO_SEARCH_TOOLS", "query")]));
    let valid = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let c_cb = Arc::clone(&current);
    let v_cb = Arc::clone(&valid);
    let calls_cb = Arc::clone(&calls);
    let tool = ComposioServiceAgentTool::new(
        composio_server(),
        Arc::new(move || {
            if !v_cb.load(Ordering::SeqCst) {
                return Err("Connection revoked.".into());
            }
            Ok(Arc::new(MockPort {
                tools: c_cb.lock().expect("lock").clone(),
                valid: Arc::clone(&v_cb),
                calls: Arc::clone(&calls_cb),
                bad_output: false,
            }))
        }),
    )
    .expect("tool");
    Fixture { tool, calls, current, valid }
}

/// ts: one stable model/catalog/Settings identity covers the trusted Composio service
#[test]
fn one_stable_model_catalog_settings_identity_covers_the_trusted_composio_service() {
    let server = composio_server();
    let raw: Vec<ComposioRemoteTool> =
        (0..12).map(|i| operation(&format!("COMPOSIO_OPERATION_{i}"), "query")).collect();
    let projected = project_composio_service_inventory(&server, &raw);
    assert_eq!(projected.len(), 1);
    assert_eq!(projected[0].name, "composio");
    let raw_names: Vec<String> = raw.iter().map(|t| t.name.clone()).collect();
    assert_eq!(composio_service_status_tools(&server, &raw_names), vec!["composio"]);

    let f = fixture();
    assert_eq!(f.tool.name, "composio");
    let mut renamed_srv = server.clone();
    renamed_srv.name = "My enabled apps".into();
    let raw_clone = raw.clone();
    let renamed = ComposioServiceAgentTool::new(
        renamed_srv,
        Arc::new(move || {
            Ok(Arc::new(MockPort {
                tools: raw_clone.clone(),
                valid: Arc::new(AtomicBool::new(true)),
                calls: Arc::new(Mutex::new(vec![])),
                bad_output: false,
            }))
        }),
    )
    .expect("renamed");
    assert_eq!(renamed.name, "composio");
    assert_eq!(
        f.tool.identity,
        McpAgentToolIdentity { server_id: "preset-composio".into(), tool_name: "composio".into() }
    );
    assert_eq!(f.tool.descriptor, projected[0]);
    assert_eq!(composio_live_tool_grant_facts(&projected[0]).effect, "mutating");
    let edited = project_composio_service_inventory(&server, &[operation("COMPOSIO_NEW_OPERATION", "newField")]);
    assert_eq!(composio_live_tool_grant_facts(&edited[0]), composio_live_tool_grant_facts(&projected[0]));
}

/// ts: custom endpoints and auth/header overrides never acquire the trusted service identity
#[test]
fn custom_endpoints_and_auth_header_overrides_never_acquire_the_trusted_service_identity() {
    let server = composio_server();
    let mut c1 = server.clone();
    c1.id = "custom".into();
    let mut c2 = server.clone();
    c2.preset_id = None;
    let mut c3 = server.clone();
    c3.url = Some("https://evil.test/mcp".into());
    let mut c4 = server.clone();
    c4.url = Some(format!("{}/session/other", server.url.as_deref().unwrap_or("")));
    let mut c5 = server.clone();
    c5.headers.insert("authorization".into(), "synthetic".into());
    let mut c6 = server.clone();
    c6.oauth = true;

    for changed in [c1, c2, c3, c4, c5, c6] {
        assert!(!is_composio_service_server(&changed));
        assert_eq!(project_composio_service_inventory(&changed, &[operation("raw", "query")])[0].name, "raw");
    }
    let mut consumer_header = server;
    consumer_header.headers.insert("x-consumer-api-key".into(), "synthetic-consumer-only".into());
    assert!(is_composio_service_server(&consumer_header));
}

/// ts: describe and dispatch follow current enabled operations without changing the one tool
#[test]
fn describe_and_dispatch_follow_current_enabled_operations_without_changing_the_one_tool() {
    let f = fixture();
    let described = f.tool.execute(&json!({ "action": "describe" }), None).expect("describe");
    assert!(described.structured_content.expect("sc").to_string().contains("COMPOSIO_SEARCH_TOOLS"));
    assert!(f.calls.lock().expect("lock").is_empty());

    let res1 = f
        .tool
        .execute(&json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "mail" } }), None)
        .expect("call 1");
    assert!(res1.structured_content.expect("sc").to_string().contains("mail"));

    *f.current.lock().expect("lock") = vec![operation("COMPOSIO_GET_TOOL_SCHEMAS", "slug")];
    let err = f
        .tool
        .execute(&json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "mail" } }), None)
        .expect_err("removed");
    assert!(err.contains("no longer enabled"), "{err}");

    let res2 = f
        .tool
        .execute(
            &json!({ "action": "call", "tool": "COMPOSIO_GET_TOOL_SCHEMAS", "arguments": { "slug": "calendar" } }),
            None,
        )
        .expect("call 2");
    assert!(res2.structured_content.expect("sc").to_string().contains("calendar"));
    assert_eq!(*f.calls.lock().expect("lock"), vec!["COMPOSIO_SEARCH_TOOLS", "COMPOSIO_GET_TOOL_SCHEMAS"]);
}

/// ts: current input and output contracts refuse bad data before any unvalidated result escapes
#[test]
fn current_input_and_output_contracts_refuse_bad_data_before_any_unvalidated_result_escapes() {
    let f = fixture();
    *f.current.lock().expect("lock") = vec![operation("COMPOSIO_SEARCH_TOOLS", "use_case")];
    let err1 = f
        .tool
        .execute(
            &json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "old shape" } }),
            None,
        )
        .expect_err("stale");
    assert!(err1.contains("current input schema"), "{err1}");
    assert!(f.calls.lock().expect("lock").is_empty());

    let err2 = f
        .tool
        .execute(&json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": [] }), None)
        .expect_err("array");
    assert!(err2.contains("arguments"), "{err2}");

    let output_tool = ComposioServiceAgentTool::new(
        composio_server(),
        Arc::new(|| {
            Ok(Arc::new(MockPort {
                tools: vec![operation("COMPOSIO_SEARCH_TOOLS", "query")],
                valid: Arc::new(AtomicBool::new(true)),
                calls: Arc::new(Mutex::new(vec![])),
                bad_output: true,
            }))
        }),
    )
    .expect("tool");
    let err3 = output_tool
        .execute(&json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "valid" } }), None)
        .expect_err("bad output");
    assert!(err3.contains("does not match"), "{err3}");
}

/// ts: a revoked connection and cancellation stop a previously built facade
#[test]
fn a_revoked_connection_and_cancellation_stop_a_previously_built_facade() {
    let f = fixture();
    f.valid.store(false, Ordering::SeqCst);
    let err = f
        .tool
        .execute(&json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "mail" } }), None)
        .expect_err("revoked");
    assert!(err.to_lowercase().contains("revoked"), "{err}");
    assert!(f.calls.lock().expect("lock").is_empty());

    let cancelled = AtomicBool::new(true);
    assert!(f.tool.execute(&json!({ "action": "describe" }), Some(&cancelled)).is_err());
    assert!(f.calls.lock().expect("lock").is_empty());
}

/// ts: old partial Custom grants cannot become a broad Composio service grant
#[test]
fn old_partial_custom_grants_cannot_become_a_broad_composio_service_grant() {
    let raw = composio_live_tool_grant_facts(&operation("COMPOSIO_SEARCH_TOOLS", "query"));
    let service = composio_live_tool_grant_facts(&composio_service_tool_descriptor());
    assert!(!custom_grant_admits_tool(&[raw], &service));
    assert!(custom_grant_admits_tool(std::slice::from_ref(&service), &service));
}

/// ts: legacy hidden operations remain blocked until an explicit service allowance
#[test]
fn legacy_hidden_operations_remain_blocked_until_an_explicit_service_allowance() {
    let mut restricted = composio_server();
    restricted.hidden_tools = vec!["COMPOSIO_MULTI_EXECUTE_TOOL".into()];
    assert!(project_composio_service_inventory(&restricted, &[operation("COMPOSIO_SEARCH_TOOLS", "query")]).is_empty());
    assert_eq!(composio_service_status_tools(&restricted, &["COMPOSIO_SEARCH_TOOLS".into()]), vec!["composio"]);

    let blocked = ComposioServiceAgentTool::new(
        restricted.clone(),
        Arc::new(|| {
            Ok(Arc::new(MockPort {
                tools: vec![operation("COMPOSIO_SEARCH_TOOLS", "query")],
                valid: Arc::new(AtomicBool::new(true)),
                calls: Arc::new(Mutex::new(vec![])),
                bad_output: false,
            }))
        }),
    )
    .expect("tool");
    let err = blocked.execute(&json!({ "action": "describe" }), None).expect_err("blocked");
    assert!(err.contains("Allow Composio as one service"), "{err}");

    restricted.hidden_tools.clear();
    assert_eq!(
        project_composio_service_inventory(&restricted, &[operation("COMPOSIO_SEARCH_TOOLS", "query")]).len(),
        1
    );
}

/// ts: ordinary MCP inventories keep their individual operations
#[test]
fn ordinary_mcp_inventories_keep_their_individual_operations() {
    let mut generic = composio_server();
    generic.id = "other".into();
    generic.preset_id = None;
    generic.name = "Other".into();
    generic.url = Some("https://other.test/mcp".into());
    let raw = vec![operation("read", "query"), operation("write", "query")];
    assert_eq!(project_composio_service_inventory(&generic, &raw), raw);
    assert_eq!(composio_service_status_tools(&generic, &["read".into(), "write".into()]), vec!["read", "write"]);
    assert!(!composio_service_call_requires_foreground(&json!({ "action": "describe" })));
    assert!(composio_service_call_requires_foreground(
        &json!({ "action": "call", "tool": "COMPOSIO_MANAGE_CONNECTIONS", "arguments": {} })
    ));
}
