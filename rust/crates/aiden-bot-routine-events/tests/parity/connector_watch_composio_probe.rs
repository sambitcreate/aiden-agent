//! port-of: main/services/bot-routine-events/connector-watch-composio-probe.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::connector_watch_composio_probe::{
    ComposioWatchProbeKind, ComposioWatchProbePage, ComposioWatchProbePort, ComposioWatchProbeResult,
    ComposioWatchProbeTool, InspectComposioWatchOptions, inspect_composio_watch_schemas,
    public_composio_watch_probe_result,
};
use aiden_bot_routine_events::util::AbortSignal;
use aiden_json::{Object, Value, json};
use async_trait::async_trait;

const SEARCH: &str = "COMPOSIO_SEARCH_TOOLS";
const SCHEMAS: &str = "COMPOSIO_GET_TOOL_SCHEMAS";

fn search_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["queries", "session"],
        "properties": {
            "queries": {
                "type": "array",
                "minItems": 1,
                "maxItems": 2,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["use_case"],
                    "properties": {
                        "use_case": { "type": "string" },
                        "known_fields": { "type": "string" }
                    }
                }
            },
            "session": {
                "type": "object",
                "additionalProperties": false,
                "required": ["generate_id"],
                "properties": {
                    "generate_id": { "type": "boolean" },
                    "id": { "type": "string" }
                }
            }
        }
    })
}

fn get_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["tool_slugs"],
        "properties": {
            "tool_slugs": { "type": "array", "minItems": 1, "items": { "type": "string" } },
            "include": { "type": "array", "items": { "type": "string", "enum": ["input_schema", "output_schema"] } },
            "session_id": { "type": "string" }
        }
    })
}

fn metadata() -> Vec<Value> {
    vec![
        json!({ "name": SEARCH, "inputSchema": search_schema(), "annotations": { "readOnlyHint": true } }),
        json!({ "name": SCHEMAS, "inputSchema": get_schema(), "annotations": { "readOnlyHint": true } }),
        json!({
            "name": "COMPOSIO_MULTI_EXECUTE_TOOL",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": { "type": "string" },
                    "tools": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool_slug": { "type": "string" },
                                "arguments": { "type": "object" }
                            }
                        }
                    }
                }
            },
            "annotations": { "readOnlyHint": false }
        }),
        json!({ "name": "COMPOSIO_MANAGE_CONNECTIONS", "inputSchema": { "type": "object" } }),
    ]
}

fn slug_for(kind: &str) -> &'static str {
    if kind == "email" { "GMAIL_FETCH_EMAILS" } else { "GOOGLECALENDAR_EVENTS_LIST" }
}

fn search_response(args: &Value) -> Value {
    let queries = args.get("queries").and_then(Value::as_array).cloned().unwrap_or_default();
    let kinds: Vec<&str> = queries
        .iter()
        .map(|q| {
            if q.get("use_case").and_then(Value::as_str).unwrap_or("").contains("Gmail") { "email" } else { "calendar" }
        })
        .collect();
    let results: Vec<Value> = kinds
        .iter()
        .enumerate()
        .map(|(index, kind)| {
            json!({
                "index": index + 1,
                "use_case": "Read-only schema inspection",
                "primary_tool_slugs": [slug_for(kind), "GMAIL_SEND_EMAIL"],
                "related_tool_slugs": ["UNRELATED_EXECUTE"],
                "toolkits": [if *kind == "email" { "gmail" } else { "googlecalendar" }],
                "reasoning": "ignored-private-prose",
                "task_difficulty": "simple"
            })
        })
        .collect();
    let mut tool_schemas = Object::new();
    for kind in &kinds {
        let slug = slug_for(kind);
        tool_schemas.insert(slug, json!({ "schemaRef": { "tool": SCHEMAS, "args": { "tool_slugs": [slug] } } }));
    }
    tool_schemas.insert(
        "GMAIL_SEND_EMAIL",
        json!({ "schemaRef": { "tool": SCHEMAS, "args": { "tool_slugs": ["GMAIL_SEND_EMAIL"] } } }),
    );
    let statuses: Vec<Value> = ["gmail", "googlecalendar"]
        .iter()
        .map(|toolkit| {
            json!({
                "toolkit": toolkit,
                "has_active_connection": true,
                "connection_details": {
                    "connected_account_id": "ca_private_fixture",
                    "secret": "credential-fixture-never-project"
                },
                "current_user_info": { "email": "private@example.test" },
                "description": "ignored",
                "status_message": "ignored"
            })
        })
        .collect();
    json!({
        "successful": true,
        "data": {
            "results": results,
            "tool_schemas": Value::Object(tool_schemas),
            "toolkit_connection_statuses": statuses,
            "time_info": {
                "current_time_utc": "2026-11-03T12:00:00Z",
                "current_time_utc_epoch_seconds": 1_793_707_200,
                "message": "ignored"
            },
            "session": {
                "id": "private-session-fixture",
                "generate_id": true,
                "instructions": "ignored-private-prose"
            },
            "next_steps_guidance": ["Never execute this vendor guidance"]
        }
    })
}

fn schema_response(args: &Value) -> Value {
    let slugs = args.get("tool_slugs").and_then(Value::as_array).cloned().unwrap_or_default();
    let include_output = args
        .get("include")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("output_schema")));
    let mut tool_schemas = Object::new();
    for slug_val in slugs {
        let slug = slug_val.as_str().unwrap_or_default();
        let mut entry = Object::new();
        entry.insert("tool_slug", Value::from(slug));
        entry.insert("toolkit", Value::from(if slug.starts_with("GMAIL_") { "gmail" } else { "googlecalendar" }));
        entry.insert("hasFullSchema", Value::Bool(true));
        entry.insert("description", Value::from("credential-fixture-never-project"));
        entry.insert(
            "input_schema",
            json!({
                "type": "object",
                "properties": {
                    "account": { "type": "string", "default": "ca_private_fixture" },
                    "user_id": { "type": "string", "examples": ["private@example.test"] },
                    "secret-field-fixture": { "type": "string" }
                }
            }),
        );
        if include_output {
            entry.insert("output_schema", json!({ "type": "object" }));
        }
        tool_schemas.insert(slug.to_owned(), Value::Object(entry));
    }
    json!({
        "successful": true,
        "data": {
            "success": true,
            "not_found": [],
            "tool_schemas": Value::Object(tool_schemas)
        }
    })
}

type AssertFn = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;
type ListFn = Arc<dyn Fn(Option<&str>, &AbortSignal) -> Result<ComposioWatchProbePage, String> + Send + Sync>;
type CallFn = Arc<dyn Fn(ComposioWatchProbeTool, &Value, &AbortSignal) -> Result<Value, String> + Send + Sync>;

struct TestHarness {
    foreground: bool,
    tools: Arc<Mutex<Vec<Value>>>,
    calls: Arc<Mutex<Vec<(ComposioWatchProbeTool, Value)>>>,
    lists: Arc<Mutex<usize>>,
    on_assert: Option<AssertFn>,
    on_list: Option<ListFn>,
    on_call: Option<CallFn>,
}

impl TestHarness {
    fn new() -> Self {
        Self {
            foreground: true,
            tools: Arc::new(Mutex::new(metadata())),
            calls: Arc::new(Mutex::new(Vec::new())),
            lists: Arc::new(Mutex::new(0)),
            on_assert: None,
            on_list: None,
            on_call: None,
        }
    }

    fn calls(&self) -> Vec<(ComposioWatchProbeTool, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn call_tools(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().iter().map(|(t, _)| t.as_str()).collect()
    }

    fn list_count(&self) -> usize {
        *self.lists.lock().unwrap()
    }
}

#[async_trait]
impl ComposioWatchProbePort for TestHarness {
    fn foreground(&self) -> bool {
        self.foreground
    }

    async fn assert_current(&self, _signal: &AbortSignal) -> Result<(), String> {
        if let Some(f) = &self.on_assert { f() } else { Ok(()) }
    }

    async fn list_tools(&self, cursor: Option<&str>, signal: &AbortSignal) -> Result<ComposioWatchProbePage, String> {
        *self.lists.lock().unwrap() += 1;
        if let Some(f) = &self.on_list {
            f(cursor, signal)
        } else {
            Ok(ComposioWatchProbePage { tools: self.tools.lock().unwrap().clone(), next_cursor: None })
        }
    }

    async fn call(&self, tool: ComposioWatchProbeTool, args: &Value, signal: &AbortSignal) -> Result<Value, String> {
        self.calls.lock().unwrap().push((tool, args.clone()));
        if let Some(f) = &self.on_call {
            f(tool, args, signal)
        } else {
            Ok(match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            })
        }
    }
}

fn opts(kind: ComposioWatchProbeKind) -> InspectComposioWatchOptions {
    InspectComposioWatchOptions { kind, signal: None, timeout_ms: None, now: None }
}

fn jstr<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap()
}

/// ts: only schema meta-reads run, requested slugs came from Search, and structural account declarations never enable watches
#[tokio::test]
async fn only_schema_meta_reads_run_requested_slugs_came_from_search_and_structural_account_declarations_never_enable_watches()
 {
    let h = TestHarness::new();
    let result = inspect_composio_watch_schemas(
        &h,
        InspectComposioWatchOptions {
            kind: ComposioWatchProbeKind::Both,
            signal: None,
            timeout_ms: None,
            now: Some(Arc::new(|| 123)),
        },
    )
    .await;
    assert_eq!(result.status, "inspected");
    assert!(!result.available);
    assert_eq!(result.code, "account_routing_unverified");
    assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
    let calls = h.calls();
    assert_eq!(calls[0].1.get("queries").unwrap().as_array().unwrap().len(), 2);
    assert!(calls[0].1.get("queries").unwrap().as_array().unwrap()[0].get("known_fields").is_none());
    assert_eq!(calls[1].1.get("tool_slugs").unwrap(), &json!(["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_EVENTS_LIST"]));
    assert_eq!(calls[1].1.get("include").unwrap(), &json!(["input_schema", "output_schema"]));
    assert_eq!(calls[1].1.get("session_id").unwrap(), &json!("private-session-fixture"));
    assert_eq!(h.list_count(), 2);
    let proof = result.private_proof.as_ref().unwrap();
    assert!(proof.account_declarations.executor);
    assert!(proof.account_declarations.upstream);
    assert_eq!(proof.candidates[0].input_fields, vec!["account".to_owned(), "user_id".to_owned()]);
    assert!(proof.candidates.iter().all(|item| {
        item.input_schema_hash.len() == 64
            && item.input_schema_hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && item.output_schema_hash.is_some()
    }));
    let retained = jstr(&result);
    for forbidden in [
        "ca_private_fixture",
        "credential-fixture",
        "private@example.test",
        "private-session-fixture",
        "secret-field-fixture",
        "ignored-private-prose",
    ] {
        assert!(!retained.contains(forbidden), "leaked {forbidden}");
    }
}

/// ts: unused Search description fields can be omitted independently while tool correlation and watch gating remain intact
#[tokio::test]
async fn unused_search_description_fields_can_be_omitted_independently_while_tool_correlation_and_watch_gating_remain_intact()
 {
    for omitted in [vec!["reasoning", "task_difficulty"], vec!["reasoning"], vec!["task_difficulty"]] {
        let mut h = TestHarness::new();
        let om = omitted.clone();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Search {
                for r in resp
                    .as_object_mut()
                    .unwrap()
                    .get_mut("data")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("results")
                    .unwrap()
                    .as_array_mut()
                    .unwrap()
                {
                    for f in &om {
                        r.as_object_mut().unwrap().remove(*f);
                    }
                }
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Both)).await;
        assert_eq!(inspected.code, "account_routing_unverified");
        assert_eq!(inspected.status, "inspected");
        assert!(!inspected.available);
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
        assert_eq!(
            h.calls()[1].1.get("tool_slugs").unwrap(),
            &json!(["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_EVENTS_LIST"])
        );
        let proof = inspected.private_proof.as_ref().unwrap();
        let kinds: Vec<&str> = proof.candidates.iter().map(|c| c.kind.as_str()).collect();
        assert_eq!(kinds, vec!["email", "calendar"]);
        assert!(proof.response_rejection.is_none());
        let s = jstr(&inspected);
        for forbidden in
            ["ca_private_fixture", "private-session-fixture", "private@example.test", "ignored-private-prose"]
        {
            assert!(!s.contains(forbidden));
        }
    }
}

/// ts: optional Search description fields reject malformed present values and never retain accepted prose
#[tokio::test]
async fn optional_search_description_fields_reject_malformed_present_values_and_never_retain_accepted_prose() {
    for field in ["reasoning", "task_difficulty"] {
        for (value, is_str) in [
            (Value::Null, false),
            (json!(123), false),
            (json!({}), false),
            (json!([]), false),
            (json!("x".repeat(4097)), true),
            (Value::String(aiden_json::JsString::from_utf16(&[0xD800])), true),
        ] {
            let mut h = TestHarness::new();
            let v = value.clone();
            h.on_call = Some(Arc::new(move |tool, args, _| {
                let mut resp = match tool {
                    ComposioWatchProbeTool::Search => search_response(args),
                    ComposioWatchProbeTool::Schemas => schema_response(args),
                };
                if tool == ComposioWatchProbeTool::Search {
                    resp.as_object_mut()
                        .unwrap()
                        .get_mut("data")
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .get_mut("results")
                        .unwrap()
                        .as_array_mut()
                        .unwrap()[0]
                        .as_object_mut()
                        .unwrap()
                        .insert(field, v.clone());
                }
                Ok(resp)
            }));
            let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
            assert_eq!(inspected.code, "invalid_response");
            assert!(!inspected.available);
            assert_eq!(h.call_tools(), vec![SEARCH]);
            let rej = inspected.private_proof.as_ref().unwrap().response_rejection.as_ref().unwrap();
            assert_eq!(rej.field, if field == "reasoning" { "result.reasoning" } else { "result.task_difficulty" });
            assert_eq!(rej.reason, if is_str { "invalid_text" } else { "expected_string" });
            let s = jstr(&inspected);
            assert!(!s.contains("ca_private_fixture"));
            assert!(!s.contains("private-session-fixture"));
        }
        let mut h = TestHarness::new();
        let prose = "private-descriptive-prose-never-authorization";
        let other_field = if field == "reasoning" { "task_difficulty" } else { "reasoning" };
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Search {
                let r = resp
                    .as_object_mut()
                    .unwrap()
                    .get_mut("data")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("results")
                    .unwrap()
                    .as_array_mut()
                    .unwrap()[0]
                    .as_object_mut()
                    .unwrap();
                r.insert(field, Value::from(prose));
                r.insert(other_field, Value::from(""));
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        assert_eq!(inspected.code, "account_routing_unverified");
        assert!(!inspected.available);
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
        assert!(!jstr(&inspected).contains(prose));
    }
}

/// ts: unused legacy connection details can be omitted independently without granting account routing
#[tokio::test]
async fn unused_legacy_connection_details_can_be_omitted_independently_without_granting_account_routing() {
    for omitted in [vec!["gmail"], vec!["googlecalendar"], vec!["gmail", "googlecalendar"]] {
        let mut h = TestHarness::new();
        let om = omitted.clone();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Search {
                for status in resp
                    .as_object_mut()
                    .unwrap()
                    .get_mut("data")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("toolkit_connection_statuses")
                    .unwrap()
                    .as_array_mut()
                    .unwrap()
                {
                    let tk = status.get("toolkit").and_then(Value::as_str).unwrap_or("").to_owned();
                    if om.contains(&tk.as_str()) {
                        status.as_object_mut().unwrap().remove("connection_details");
                    }
                }
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Both)).await;
        assert_eq!(inspected.status, "inspected");
        assert_eq!(inspected.code, "account_routing_unverified");
        assert!(!inspected.available);
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
        assert_eq!(
            h.calls()[1].1.get("tool_slugs").unwrap(),
            &json!(["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_EVENTS_LIST"])
        );
        assert_eq!(
            aiden_json::to_value(&inspected.private_proof.as_ref().unwrap().active_connection_reported).unwrap(),
            json!({ "email": true, "calendar": true })
        );
        assert!(!jstr(&inspected).contains("ca_private_fixture"));
    }
}

/// ts: present legacy connection details must be objects without incomplete markers
#[tokio::test]
async fn present_legacy_connection_details_must_be_objects_without_incomplete_markers() {
    for (details, is_obj) in [
        (Value::Null, false),
        (json!(false), false),
        (json!(123), false),
        (json!("private-connection-details"), false),
        (json!([]), false),
        (json!({ "truncated": true }), true),
        (json!({ "next_cursor": "private-connection-cursor" }), true),
    ] {
        let mut h = TestHarness::new();
        let d = details.clone();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Search {
                resp.as_object_mut()
                    .unwrap()
                    .get_mut("data")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("toolkit_connection_statuses")
                    .unwrap()
                    .as_array_mut()
                    .unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("connection_details", d.clone());
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        let diagnostic = inspected.private_proof.as_ref().unwrap().response_rejection.as_ref().unwrap();
        assert_eq!(inspected.code, "invalid_response");
        assert!(!inspected.available);
        assert_eq!(diagnostic.stage, "connections");
        assert_eq!(diagnostic.reason, if is_obj { "incomplete" } else { "expected_object" });
        assert_eq!(h.call_tools(), vec![SEARCH]);
        let s = jstr(&inspected);
        assert!(!s.contains("private-connection-details"));
        assert!(!s.contains("private-connection-cursor"));
    }
}

/// ts: connection account diagnostics retain only fixed types/counts on success and later schema rejection
#[tokio::test]
async fn connection_account_diagnostics_retain_only_fixed_types_counts_on_success_and_later_schema_rejection() {
    for fail_later in [false, true] {
        let marker = "private-account-id-alias-user-status-and-unknown-key";
        let number: i64 = 9_876_543_210_123;
        let mut h = TestHarness::new();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            let data = resp.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            if tool == ComposioWatchProbeTool::Search {
                let statuses = data.get_mut("toolkit_connection_statuses").unwrap().as_array_mut().unwrap();
                statuses[0].as_object_mut().unwrap().remove("connection_details");
                let mut uinfo = Object::new();
                uinfo.insert(marker, Value::from(marker));
                let mut acc0 = Object::new();
                acc0.insert("id", Value::from(marker));
                acc0.insert("alias", Value::Null);
                acc0.insert("user_info", Value::Object(uinfo));
                acc0.insert("status", Value::from(marker));
                acc0.insert("created_at", Value::from(number));
                acc0.insert("is_default", Value::Bool(true));
                acc0.insert("account_type", Value::from(marker));
                acc0.insert(marker, Value::from(marker));
                statuses[0].as_object_mut().unwrap().insert(
                    "accounts",
                    json!([Value::Object(acc0), { "id": "second-private-account-must-not-be-retained" }]),
                );
                let mut sel = Object::new();
                sel.insert(marker, Value::from(marker));
                statuses[0].as_object_mut().unwrap().insert("account_selection", Value::Object(sel));
                statuses[1].as_object_mut().unwrap().insert("accounts", json!([]));
                statuses[1].as_object_mut().unwrap().insert("account_selection", Value::from(marker));
            } else if fail_later {
                data.insert("success", Value::Bool(false));
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Both)).await;
        assert_eq!(inspected.code, if fail_later { "schemas_incomplete" } else { "account_routing_unverified" });
        assert!(!inspected.available);
        let shapes = inspected.private_proof.as_ref().unwrap().connection_metadata.as_ref().unwrap();
        assert_eq!(
            aiden_json::to_value(shapes).unwrap(),
            json!([
                {
                    "kind": "email",
                    "accounts": { "type": "array", "count": 2 },
                    "account_selection": { "type": "object", "count": 1 },
                    "firstAccount": {
                        "value": { "type": "object", "count": 8 },
                        "statusIsActive": false,
                        "idFormat": "other",
                        "fields": {
                            "id": { "type": "string", "count": marker.len() },
                            "alias": { "type": "null" },
                            "user_info": { "type": "object", "count": 1 },
                            "status": { "type": "string", "count": marker.len() },
                            "created_at": { "type": "number" },
                            "is_default": { "type": "boolean" },
                            "account_type": { "type": "string", "count": marker.len() }
                        }
                    }
                },
                {
                    "kind": "calendar",
                    "accounts": { "type": "array", "count": 0 },
                    "account_selection": { "type": "string", "count": marker.len() }
                }
            ])
        );
        let retained = jstr(&inspected);
        for forbidden in [
            marker,
            &number.to_string(),
            "second-private-account-must-not-be-retained",
            "ca_private_fixture",
            "private@example.test",
        ] {
            assert!(!retained.contains(forbidden));
        }
        assert!(retained.len() < 32 * 1024);
        assert!(!jstr(&public_composio_watch_probe_result(&inspected)).contains("connectionMetadata"));
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
        let calls_json: Vec<Value> = h.calls().into_iter().map(|(_, a)| a).collect();
        assert!(!jstr(&calls_json).contains(marker));
    }
}

/// ts: account metadata diagnostics do not validate identities, choose defaults or retain unknown toolkit names
#[tokio::test]
async fn account_metadata_diagnostics_do_not_validate_identities_choose_defaults_or_retain_unknown_toolkit_names() {
    let mut h = TestHarness::new();
    h.on_call = Some(Arc::new(|tool, args, _| {
        let mut resp = match tool {
            ComposioWatchProbeTool::Search => search_response(args),
            ComposioWatchProbeTool::Schemas => schema_response(args),
        };
        if tool == ComposioWatchProbeTool::Search {
            let status = resp
                .as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("toolkit_connection_statuses")
                .unwrap()
                .as_array_mut()
                .unwrap()[0]
                .as_object_mut()
                .unwrap();
            status.insert("toolkit", Value::from("private-unknown-toolkit"));
            status.insert("accounts", json!([null]));
            status.insert("account_selection", Value::Bool(false));
        }
        Ok(resp)
    }));
    let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
    assert_eq!(inspected.code, "account_routing_unverified");
    assert!(!inspected.available);
    let shape = &inspected.private_proof.as_ref().unwrap().connection_metadata.as_ref().unwrap()[0];
    assert_eq!(shape.kind, "other");
    assert_eq!(aiden_json::to_value(&shape.account_selection).unwrap(), json!({ "type": "boolean" }));
    let first = shape.first_account.as_ref().unwrap();
    assert_eq!(aiden_json::to_value(&first.value).unwrap(), json!({ "type": "null" }));
    assert_eq!(first.id_format, "missing");
    assert!(!first.status_is_active);
    let fields_val = aiden_json::to_value(&first.fields).unwrap();
    assert!(fields_val.as_object().unwrap().values().all(|f| f.get("type").and_then(Value::as_str) == Some("missing")));
    assert!(!jstr(&inspected).contains("private-unknown-toolkit"));
    assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
}

/// ts: account diagnostics classify only fixed ID syntax and exact ACTIVE status without retaining either value
#[tokio::test]
async fn account_diagnostics_classify_only_fixed_id_syntax_and_exact_active_status_without_retaining_either_value() {
    let cases: [(Option<&str>, Option<Value>, &str, bool); 6] = [
        (Some("ca_0123abcdABCD"), Some(json!("ACTIVE")), "ca_id", true),
        (Some("12345678-1234-5678-9abc-def012345678"), Some(json!("active")), "uuid", false),
        (Some("private-account-identity"), Some(json!("PRIVATE-STATUS")), "other", false),
        (Some("ca_short"), Some(Value::Null), "other", false),
        (Some("ca_0123abcd/injected"), Some(json!("ACTIVE ")), "other", false),
        (None, None, "missing", false),
    ];
    for (id, status, format, active) in cases {
        let mut h = TestHarness::new();
        let id_owned = id.map(str::to_owned);
        let status_owned = status.clone();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Search {
                let mut acc = Object::new();
                if let Some(id_str) = &id_owned {
                    acc.insert("id", Value::from(id_str.as_str()));
                }
                if let Some(st) = &status_owned {
                    acc.insert("status", st.clone());
                }
                resp.as_object_mut()
                    .unwrap()
                    .get_mut("data")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("toolkit_connection_statuses")
                    .unwrap()
                    .as_array_mut()
                    .unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("accounts", json!([Value::Object(acc)]));
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        let facts = inspected.private_proof.as_ref().unwrap().connection_metadata.as_ref().unwrap()[0]
            .first_account
            .as_ref()
            .unwrap();
        assert_eq!(inspected.code, "account_routing_unverified");
        assert!(!inspected.available);
        assert_eq!(facts.id_format, format);
        assert_eq!(facts.status_is_active, active);
        let s = jstr(&inspected);
        if let Some(id_str) = id {
            assert!(!s.contains(id_str));
        }
        if let Some(Value::String(st)) = &status {
            assert!(!s.contains(&jstr(st)));
        }
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
    }
}

/// ts: GetSchemas toolkit labels match only the requested fixed namespace across ASCII case variants
#[tokio::test]
async fn get_schemas_toolkit_labels_match_only_the_requested_fixed_namespace_across_ascii_case_variants() {
    for labels in [["gmail", "googlecalendar"], ["GMAIL", "GOOGLECALENDAR"], ["GmAiL", "GoogleCalendar"]] {
        let mut h = TestHarness::new();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Schemas {
                let ts = resp
                    .as_object_mut()
                    .unwrap()
                    .get_mut("data")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap();
                ts.get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("toolkit", Value::from(labels[0]));
                ts.get_mut("GOOGLECALENDAR_EVENTS_LIST")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("toolkit", Value::from(labels[1]));
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Both)).await;
        assert_eq!(inspected.code, "account_routing_unverified");
        assert!(!inspected.available);
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
        assert_eq!(
            h.calls()[1].1.get("tool_slugs").unwrap(),
            &json!(["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_EVENTS_LIST"])
        );
        let cands = &inspected.private_proof.as_ref().unwrap().candidates;
        let pairs: Vec<(&str, &str)> = cands.iter().map(|c| (c.kind.as_str(), c.slug.as_str())).collect();
        assert_eq!(pairs, vec![("email", "GMAIL_FETCH_EMAILS"), ("calendar", "GOOGLECALENDAR_EVENTS_LIST")]);
        let classes: Vec<&str> = cands.iter().map(|c| c.toolkit_classification.as_deref().unwrap()).collect();
        let expected = if labels[0] == "gmail" { "exact_known" } else { "matching_known_case_variant" };
        assert_eq!(classes, vec![expected, expected]);
    }
}

/// ts: GetSchemas rejects cross-toolkit and non-ASCII or padded label lookalikes without retaining their values
#[tokio::test]
async fn get_schemas_rejects_cross_toolkit_and_non_ascii_or_padded_label_lookalikes_without_retaining_their_values() {
    for (kind, kind_str, labels) in [
        (
            ComposioWatchProbeKind::Email,
            "email",
            vec![
                "googlecalendar",
                "GOOGLECALENDAR",
                " gmail",
                "gmail ",
                "gm\u{0430}il",
                "gma\u{0131}l",
                "gmail_v2",
                "private-toolkit-name",
            ],
        ),
        (
            ComposioWatchProbeKind::Calendar,
            "calendar",
            vec![
                "gmail",
                "GMAIL",
                "googlecalendar ",
                "google-calendar",
                "g\u{03bf}\u{03bf}glecalendar",
                "private-calendar-toolkit",
            ],
        ),
    ] {
        for label in labels {
            let mut h = TestHarness::new();
            let lbl = label.to_owned();
            let sl = slug_for(kind_str);
            h.on_call = Some(Arc::new(move |tool, args, _| {
                let mut resp = match tool {
                    ComposioWatchProbeTool::Search => search_response(args),
                    ComposioWatchProbeTool::Schemas => schema_response(args),
                };
                if tool == ComposioWatchProbeTool::Schemas {
                    resp.as_object_mut()
                        .unwrap()
                        .get_mut("data")
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .get_mut("tool_schemas")
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .get_mut(sl)
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .insert("toolkit", Value::from(lbl.as_str()));
                }
                Ok(resp)
            }));
            let inspected = inspect_composio_watch_schemas(&h, opts(kind)).await;
            let diagnostic = inspected.private_proof.as_ref().unwrap().response_rejection.as_ref().unwrap();
            assert_eq!(inspected.code, "schemas_incomplete");
            assert!(!inspected.available);
            assert_eq!(diagnostic.field, "definition.toolkit");
            assert_eq!(diagnostic.toolkit_classification.as_deref(), Some("other"));
            assert!(inspected.private_proof.as_ref().unwrap().candidates.is_empty());
            assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
            assert!(!jstr(&inspected).contains(&jstr(&label)));
            assert!(!jstr(&public_composio_watch_probe_result(&inspected)).contains("toolkitClassification"));
        }
    }
}

/// ts: fixed toolkit classification diagnoses later schema failure and never repairs a different slug
#[tokio::test]
async fn fixed_toolkit_classification_diagnoses_later_schema_failure_and_never_repairs_a_different_slug() {
    for (label, classification) in [("gmail", "exact_known"), ("GMAIL", "matching_known_case_variant")] {
        let mut h = TestHarness::new();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut resp = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Schemas {
                let def = resp
                    .as_object_mut()
                    .unwrap()
                    .get_mut("data")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap();
                def.insert("toolkit", Value::from(label));
                def.insert("input_schema", json!({ "type": "array" }));
            }
            Ok(resp)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        assert_eq!(inspected.code, "invalid_response");
        let rej = inspected.private_proof.as_ref().unwrap().response_rejection.as_ref().unwrap();
        assert_eq!(rej.field, "input_schema.type");
        assert_eq!(rej.toolkit_classification.as_deref(), Some(classification));
        assert!(!inspected.available);
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
    }
    let mut h = TestHarness::new();
    h.on_call = Some(Arc::new(|tool, args, _| {
        let mut resp = match tool {
            ComposioWatchProbeTool::Search => search_response(args),
            ComposioWatchProbeTool::Schemas => schema_response(args),
        };
        if tool == ComposioWatchProbeTool::Schemas {
            let def = resp
                .as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("tool_schemas")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("GMAIL_FETCH_EMAILS")
                .unwrap()
                .as_object_mut()
                .unwrap();
            def.insert("toolkit", Value::from("GMAIL"));
            def.insert("tool_slug", Value::from("GMAIL_GET_PROFILE"));
        }
        Ok(resp)
    }));
    let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
    assert_eq!(inspected.code, "schemas_incomplete");
    assert_eq!(
        inspected.private_proof.as_ref().unwrap().response_rejection.as_ref().unwrap().field,
        "definition.tool_slug"
    );
    assert!(!inspected.available);
}

/// ts: the public projection contains only safe facts even if a caller attaches private extras
#[tokio::test]
async fn the_public_projection_contains_only_safe_facts_even_if_a_caller_attaches_private_extras() {
    let h = TestHarness::new();
    let result = inspect_composio_watch_schemas(
        &h,
        InspectComposioWatchOptions {
            kind: ComposioWatchProbeKind::Email,
            signal: None,
            timeout_ms: None,
            now: Some(Arc::new(|| 321)),
        },
    )
    .await;
    let view = public_composio_watch_probe_result(&result);
    let view_val = aiden_json::to_value(&view).unwrap();
    let mut keys: Vec<String> = view_val.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["available", "checkedAt", "code", "message", "status"]);
    assert_eq!(view.checked_at, 321);
    assert!(!view.available);
    assert_eq!(
        view.message,
        "Composio’s watch schemas were inspected. This metadata check does not verify account routing."
    );
    let view_str = jstr(&view);
    assert!(!view_str.contains("SchemaHash"));
    assert!(!view_str.contains("credential-fixture"));

    let mut invalid_input = result.clone();
    invalid_input.code = "credential-fixture".to_owned();
    invalid_input.status = "credential-fixture".to_owned();
    invalid_input.checked_at = -1;
    let invalid = public_composio_watch_probe_result(&invalid_input);
    assert_eq!(invalid.code, "inspection_failed");
    assert_eq!(invalid.status, "unavailable");
    assert_eq!(invalid.checked_at, 0);
}

/// ts: background, unsupported request and pre-aborted calls do not contact the connector
#[tokio::test]
async fn background_unsupported_request_and_pre_aborted_calls_do_not_contact_the_connector() {
    let mut bg = TestHarness::new();
    bg.foreground = false;
    assert_eq!(
        inspect_composio_watch_schemas(&bg, opts(ComposioWatchProbeKind::Email)).await.code,
        "foreground_required"
    );
    assert_eq!(bg.list_count(), 0);
    assert!(bg.calls().is_empty());

    let h = TestHarness::new();
    assert_eq!(
        inspect_composio_watch_schemas(
            &h,
            InspectComposioWatchOptions {
                kind: ComposioWatchProbeKind::Email,
                signal: None,
                timeout_ms: Some(20_000),
                now: None
            }
        )
        .await
        .code,
        "unsupported_request"
    );
    let controller = AbortSignal::new();
    controller.abort("cancelled");
    assert_eq!(
        inspect_composio_watch_schemas(
            &h,
            InspectComposioWatchOptions {
                kind: ComposioWatchProbeKind::Email,
                signal: Some(controller),
                timeout_ms: None,
                now: None
            }
        )
        .await
        .code,
        "cancelled"
    );
    assert_eq!(h.list_count(), 0);
    assert!(h.calls().is_empty());
}

/// ts: unknown or malformed meta schemas are refused before constructing an operation
#[tokio::test]
async fn unknown_or_malformed_meta_schemas_are_refused_before_constructing_an_operation() {
    let changes: [fn(&mut Vec<Value>); 3] = [
        |tools| {
            tools[0].as_object_mut().unwrap().insert("inputSchema", json!({ "type": "array" }));
        },
        |tools| {
            let mut s = search_schema();
            s.as_object_mut().unwrap().insert("pattern", json!("(a+)+$"));
            tools[0].as_object_mut().unwrap().insert("inputSchema", s);
        },
        |tools| {
            tools[0].as_object_mut().unwrap().insert("annotations", json!({ "readOnlyHint": false }));
        },
    ];
    for change in changes {
        let h = TestHarness::new();
        change(&mut h.tools.lock().unwrap());
        assert_eq!(
            inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
            "unsupported_meta_schema"
        );
        assert!(h.calls().is_empty());
    }
}

/// ts: a changed GetSchemas schema is checked again and cannot force an unknown argument
#[tokio::test]
async fn a_changed_get_schemas_schema_is_checked_again_and_cannot_force_an_unknown_argument() {
    let mut h = TestHarness::new();
    let lists = Arc::new(Mutex::new(0usize));
    let l = lists.clone();
    h.on_list = Some(Arc::new(move |_, _| {
        let mut count = l.lock().unwrap();
        *count += 1;
        let tools = if *count == 1 {
            metadata()
        } else {
            metadata()
                .into_iter()
                .map(|mut t| {
                    if t.get("name").and_then(Value::as_str) == Some(SCHEMAS) {
                        let mut gs = get_schema();
                        gs.as_object_mut().unwrap().insert("required", json!(["tool_slugs", "execute_app"]));
                        t.as_object_mut().unwrap().insert("inputSchema", gs);
                    }
                    t
                })
                .collect()
        };
        Ok(ComposioWatchProbePage { tools, next_cursor: None })
    }));
    assert_eq!(
        inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
        "unsupported_meta_schema"
    );
    assert_eq!(h.call_tools(), vec![SEARCH]);
}

/// ts: output-schema requests follow the installed include vocabulary; absent support does not get invented
#[tokio::test]
async fn output_schema_requests_follow_the_installed_include_vocabulary_absent_support_does_not_get_invented() {
    let h = TestHarness::new();
    let mut gs = get_schema();
    let tool_slugs = gs.get("properties").unwrap().get("tool_slugs").unwrap().clone();
    gs.as_object_mut().unwrap().insert("properties", json!({ "tool_slugs": tool_slugs }));
    h.tools.lock().unwrap()[1].as_object_mut().unwrap().insert("inputSchema", gs);
    let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
    assert_eq!(result.code, "account_routing_unverified");
    assert!(h.calls()[1].1.get("include").is_none());
    assert!(h.calls()[1].1.get("session_id").is_none());
    assert!(result.private_proof.as_ref().unwrap().candidates[0].output_schema_hash.is_none());
}

/// ts: partial, unknown and tool-error envelopes never become accepted schema proof or leak error text
#[tokio::test]
async fn partial_unknown_and_tool_error_envelopes_never_become_accepted_schema_proof_or_leak_error_text() {
    for response in [
        json!({ "successful": false, "error": "credential-fixture", "data": {} }),
        json!({ "isError": true, "content": [{ "type": "text", "text": "credential-fixture" }] }),
        json!({ "successful": true, "data": { "results": [] } }),
    ] {
        let mut h = TestHarness::new();
        let r = response.clone();
        h.on_call = Some(Arc::new(move |_, _, _| Ok(r.clone())));
        let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        assert!(!result.available);
        let proof = result.private_proof.as_ref().unwrap();
        assert!(proof.candidates.is_empty());
        let rej = proof.response_rejection.as_ref().unwrap();
        assert!(rej.calls.search_started);
        assert!(!rej.calls.schemas_started);
        assert!(!jstr(&result).contains("credential-fixture"));
        assert!(!jstr(&public_composio_watch_probe_result(&result)).contains("credential-fixture"));
    }
    let mut h = TestHarness::new();
    h.on_call = Some(Arc::new(|tool, args, _| {
        if tool == ComposioWatchProbeTool::Schemas {
            Ok(
                json!({ "successful": true, "data": { "success": false, "not_found": ["GMAIL_FETCH_EMAILS"], "tool_schemas": {} } }),
            )
        } else {
            Ok(search_response(args))
        }
    }));
    assert_eq!(
        inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
        "schemas_incomplete"
    );
}

/// ts: GetSchemas cannot substitute a different operation or return an incomplete definition
#[tokio::test]
async fn get_schemas_cannot_substitute_a_different_operation_or_return_an_incomplete_definition() {
    for extra in [true, false] {
        let mut h = TestHarness::new();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            if tool != ComposioWatchProbeTool::Schemas {
                return Ok(search_response(args));
            }
            let mut resp = schema_response(args);
            let ts = resp
                .as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("tool_schemas")
                .unwrap()
                .as_object_mut()
                .unwrap();
            if extra {
                let v = ts.get("GMAIL_FETCH_EMAILS").unwrap().clone();
                ts.insert("GMAIL_SEND_EMAIL", v);
            } else {
                ts.remove("GMAIL_FETCH_EMAILS");
            }
            Ok(resp)
        }));
        assert_eq!(
            inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
            "schemas_incomplete"
        );
    }
}

/// ts: an unreturned allowlisted slug and returned write tools are never sent to GetSchemas
#[tokio::test]
async fn an_unreturned_allowlisted_slug_and_returned_write_tools_are_never_sent_to_get_schemas() {
    let mut h = TestHarness::new();
    h.on_call = Some(Arc::new(|tool, args, _| {
        if tool != ComposioWatchProbeTool::Search {
            return Ok(schema_response(args));
        }
        let mut resp = search_response(args);
        resp.as_object_mut()
            .unwrap()
            .get_mut("data")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .get_mut("results")
            .unwrap()
            .as_array_mut()
            .unwrap()[0]
            .as_object_mut()
            .unwrap()
            .insert("primary_tool_slugs", json!(["GMAIL_SEND_EMAIL"]));
        Ok(resp)
    }));
    assert_eq!(inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code, "no_matching_tools");
    assert_eq!(h.call_tools(), vec![SEARCH]);
}

/// ts: access is rechecked after a metadata page and after a Search response
#[tokio::test]
async fn access_is_rechecked_after_a_metadata_page_and_after_a_search_response() {
    for at in ["inventory", "search"] {
        let mut h = TestHarness::new();
        let revoked = Arc::new(Mutex::new(false));
        let rev_a = revoked.clone();
        h.on_assert =
            Some(Arc::new(move || if *rev_a.lock().unwrap() { Err("credential-fixture".to_owned()) } else { Ok(()) }));
        let rev_l = revoked.clone();
        let tools_ref = h.tools.clone();
        h.on_list = Some(Arc::new(move |_, _| {
            let page = ComposioWatchProbePage { tools: tools_ref.lock().unwrap().clone(), next_cursor: None };
            if at == "inventory" {
                *rev_l.lock().unwrap() = true;
            }
            Ok(page)
        }));
        let rev_c = revoked.clone();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let v = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if at == "search" {
                *rev_c.lock().unwrap() = true;
            }
            Ok(v)
        }));
        assert_eq!(
            inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
            "access_changed"
        );
        assert_eq!(h.calls().len(), if at == "search" { 1 } else { 0 });
    }
}

/// ts: inventory pagination is complete and bounded; repeated or endless cursors cannot start a read
#[tokio::test]
async fn inventory_pagination_is_complete_and_bounded_repeated_or_endless_cursors_cannot_start_a_read() {
    for repeated in [true, false] {
        let mut h = TestHarness::new();
        let pages = Arc::new(Mutex::new(0usize));
        let p = pages.clone();
        h.on_list = Some(Arc::new(move |_, _| {
            let mut count = p.lock().unwrap();
            *count += 1;
            let cursor = if repeated { "same".to_owned() } else { format!("page-{}", *count) };
            Ok(ComposioWatchProbePage { tools: vec![], next_cursor: Some(Value::from(cursor)) })
        }));
        assert_eq!(
            inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
            "invalid_inventory"
        );
        assert!(h.calls().is_empty());
        assert_eq!(*pages.lock().unwrap(), if repeated { 2 } else { 4 });
    }
}

/// ts: oversized replies and accessor-bearing results fail closed without evaluating getters
#[tokio::test]
async fn oversized_replies_and_accessor_bearing_results_fail_closed_without_evaluating_getters() {
    let mut h = TestHarness::new();
    h.on_call = Some(Arc::new(|_, args, _| {
        let mut result = search_response(args);
        result
            .as_object_mut()
            .unwrap()
            .get_mut("data")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .get_mut("results")
            .unwrap()
            .as_array_mut()
            .unwrap()[0]
            .as_object_mut()
            .unwrap()
            .insert("reasoning", Value::from("x".repeat(256 * 1024)));
        Ok(result)
    }));
    assert_eq!(inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code, "limit_exceeded");
}

struct BlockingPort {
    signal_seen: Arc<Mutex<Option<AbortSignal>>>,
    release: Arc<tokio::sync::Notify>,
    calls: Arc<Mutex<usize>>,
}

#[async_trait]
impl ComposioWatchProbePort for BlockingPort {
    fn foreground(&self) -> bool {
        true
    }
    async fn assert_current(&self, _signal: &AbortSignal) -> Result<(), String> {
        Ok(())
    }
    async fn list_tools(&self, _cursor: Option<&str>, signal: &AbortSignal) -> Result<ComposioWatchProbePage, String> {
        *self.signal_seen.lock().unwrap() = Some(signal.clone());
        self.release.notified().await;
        Ok(ComposioWatchProbePage { tools: metadata(), next_cursor: None })
    }
    async fn call(&self, _tool: ComposioWatchProbeTool, _args: &Value, _signal: &AbortSignal) -> Result<Value, String> {
        *self.calls.lock().unwrap() += 1;
        Ok(json!({}))
    }
}

/// ts: the total deadline ends a noncooperative port and late metadata cannot start Search
#[tokio::test]
async fn the_total_deadline_ends_a_noncooperative_port_and_late_metadata_cannot_start_search() {
    let port = BlockingPort {
        signal_seen: Arc::new(Mutex::new(None)),
        release: Arc::new(tokio::sync::Notify::new()),
        calls: Arc::new(Mutex::new(0)),
    };
    let result = inspect_composio_watch_schemas(
        &port,
        InspectComposioWatchOptions {
            kind: ComposioWatchProbeKind::Email,
            signal: None,
            timeout_ms: Some(10),
            now: None,
        },
    )
    .await;
    assert_eq!(result.code, "timed_out");
    assert!(port.signal_seen.lock().unwrap().as_ref().unwrap().is_aborted());
    port.release.notify_waiters();
    tokio::task::yield_now().await;
    assert_eq!(*port.calls.lock().unwrap(), 0);
}

/// ts: cancellation during Search prevents the second meta operation
#[tokio::test]
async fn cancellation_during_search_prevents_the_second_meta_operation() {
    let mut h = TestHarness::new();
    let controller = AbortSignal::new();
    let ctrl = controller.clone();
    h.on_call = Some(Arc::new(move |tool, args, _| {
        let value = match tool {
            ComposioWatchProbeTool::Search => search_response(args),
            ComposioWatchProbeTool::Schemas => schema_response(args),
        };
        ctrl.abort("cancelled");
        Ok(value)
    }));
    let result = inspect_composio_watch_schemas(
        &h,
        InspectComposioWatchOptions {
            kind: ComposioWatchProbeKind::Email,
            signal: Some(controller),
            timeout_ms: None,
            now: None,
        },
    )
    .await;
    assert_eq!(result.code, "cancelled");
    assert_eq!(h.call_tools(), vec![SEARCH]);
}

/// ts: metadata reply budgets also cap aggregate bytes across otherwise valid pages
#[tokio::test]
async fn metadata_reply_budgets_also_cap_aggregate_bytes_across_otherwise_valid_pages() {
    let mut h = TestHarness::new();
    h.on_list = Some(Arc::new(|cursor, _| {
        let page: usize = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        let mut tools = if page == 0 { metadata() } else { Vec::new() };
        tools.push(json!({ "name": format!("UNRELATED_{page}"), "description": "x".repeat(190 * 1024) }));
        let next_cursor = if page < 2 { Some(Value::from((page + 1).to_string())) } else { None };
        Ok(ComposioWatchProbePage { tools, next_cursor })
    }));
    let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
    assert_eq!(result.code, "limit_exceeded");
    assert_eq!(h.call_tools(), vec![SEARCH]);
}

/// ts: one complete MCP JSON representation is accepted, while conflicting representations are rejected
#[tokio::test]
async fn one_complete_mcp_json_representation_is_accepted_while_conflicting_representations_are_rejected() {
    for conflict in [false, true] {
        let mut h = TestHarness::new();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let data = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            let structured = if conflict { json!({ "successful": false }) } else { data.clone() };
            Ok(json!({
                "content": [{ "type": "text", "text": aiden_json::to_string(&data) }],
                "structuredContent": structured
            }))
        }));
        let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Calendar)).await;
        assert_eq!(result.code, if conflict { "tool_failed" } else { "account_routing_unverified" });
        assert!(!result.available);
    }
    let mut h = TestHarness::new();
    h.on_call = Some(Arc::new(|tool, args, _| {
        let data = match tool {
            ComposioWatchProbeTool::Search => search_response(args),
            ComposioWatchProbeTool::Schemas => schema_response(args),
        };
        Ok(json!({ "content": [], "structuredContent": data }))
    }));
    assert_eq!(
        inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
        "account_routing_unverified"
    );
}

/// ts: offloaded or explicitly truncated metadata cannot be treated as a complete proof
#[tokio::test]
async fn offloaded_or_explicitly_truncated_metadata_cannot_be_treated_as_a_complete_proof() {
    for (k, v) in [
        ("truncated", json!(true)),
        ("remote_file_info", json!({ "url": "https://example.test/private" })),
        ("nextPageToken", json!("unfollowed-page")),
    ] {
        let mut h = TestHarness::new();
        let val = v.clone();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut reply = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            reply.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap().insert(k, val.clone());
            Ok(reply)
        }));
        assert_eq!(
            inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await.code,
            "invalid_response"
        );
        assert_eq!(h.call_tools(), vec![SEARCH]);
    }
}

/// ts: rejected meta-tool contracts retain only closed structural reasons and hashes
#[tokio::test]
async fn rejected_meta_tool_contracts_retain_only_closed_structural_reasons_and_hashes() {
    let private_marker = "private-account-credential-schema-name-and-default";
    let cases: Vec<(&str, Box<dyn Fn(&mut Vec<Value>)>, &str, &str, Option<&str>)> = vec![
        (
            "missing Search",
            Box::new(|tools| {
                tools.remove(0);
            }),
            "missing_tool",
            "initial_inventory",
            None,
        ),
        (
            "explicitly not read-only",
            Box::new(|tools| {
                tools[0].as_object_mut().unwrap().insert("annotations", json!({ "readOnlyHint": false }));
            }),
            "read_only_false",
            "initial_inventory",
            None,
        ),
        (
            "known unsupported dialect keyword",
            Box::new(move |tools| {
                let mut s = search_schema();
                s.as_object_mut().unwrap().insert("$schema", Value::from(private_marker));
                tools[0].as_object_mut().unwrap().insert("inputSchema", s);
            }),
            "unsupported_keyword",
            "initial_inventory",
            Some("$schema"),
        ),
        (
            "unknown keyword",
            Box::new(move |tools| {
                let mut s = search_schema();
                s.as_object_mut().unwrap().insert(private_marker, json!({ "default": private_marker }));
                tools[0].as_object_mut().unwrap().insert("inputSchema", s);
            }),
            "unsupported_keyword",
            "initial_inventory",
            Some("other"),
        ),
        (
            "empty unknown keyword",
            Box::new(move |tools| {
                let mut s = search_schema();
                s.as_object_mut().unwrap().insert("", Value::from(private_marker));
                tools[0].as_object_mut().unwrap().insert("inputSchema", s);
            }),
            "unsupported_keyword",
            "initial_inventory",
            Some("other"),
        ),
        (
            "non-object root",
            Box::new(|tools| {
                tools[0].as_object_mut().unwrap().insert("inputSchema", json!({ "type": "array", "properties": {} }));
            }),
            "root_type",
            "initial_inventory",
            None,
        ),
        (
            "missing root properties",
            Box::new(|tools| {
                tools[0].as_object_mut().unwrap().insert("inputSchema", json!({ "type": "object" }));
            }),
            "root_properties",
            "initial_inventory",
            None,
        ),
        (
            "invalid schema compilation",
            Box::new(move |tools| {
                let mut s = search_schema();
                s.as_object_mut().unwrap().insert("required", Value::from(private_marker));
                tools[0].as_object_mut().unwrap().insert("inputSchema", s);
            }),
            "schema_compile",
            "initial_inventory",
            Some("type"),
        ),
        (
            "incompatible host argument shape",
            Box::new(move |tools| {
                let mut s = search_schema();
                s.as_object_mut()
                    .unwrap()
                    .get_mut("properties")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("queries", json!({ "type": "string", "default": private_marker }));
                tools[0].as_object_mut().unwrap().insert("inputSchema", s);
            }),
            "argument_shape",
            "search_arguments",
            None,
        ),
        (
            "required unknown argument",
            Box::new(move |tools| {
                let mut s = search_schema();
                s.as_object_mut()
                    .unwrap()
                    .get_mut("required")
                    .unwrap()
                    .as_array_mut()
                    .unwrap()
                    .push(Value::from(private_marker));
                tools[0].as_object_mut().unwrap().insert("inputSchema", s);
            }),
            "argument_validation",
            "search_arguments",
            Some("required"),
        ),
    ];
    for (label, change, reason, stage, keyword) in cases {
        let h = TestHarness::new();
        change(&mut h.tools.lock().unwrap());
        let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        assert_eq!(result.code, "unsupported_meta_schema", "{label}");
        assert!(!result.available);
        assert!(h.calls().is_empty());
        let proof = result.private_proof.as_ref().unwrap();
        let rejection = proof.rejection.as_ref().unwrap();
        assert_eq!(rejection.tool, SEARCH);
        assert_eq!(rejection.reason, reason, "{label}");
        assert_eq!(rejection.stage, stage, "{label}");
        assert_eq!(rejection.keyword.as_deref(), keyword, "{label}");
        let mut expected_keys = vec!["compatibility", "inventory", "reason", "root", "stage", "tool"];
        if keyword.is_some() {
            expected_keys.push("keyword");
        }
        if reason != "missing_tool" {
            expected_keys.push("schemaHash");
        }
        expected_keys.sort();
        let rej_val = aiden_json::to_value(rejection).unwrap();
        let mut actual_keys: Vec<String> = rej_val.as_object().unwrap().keys().cloned().collect();
        actual_keys.sort();
        assert_eq!(actual_keys, expected_keys, "{label}");
        if reason != "missing_tool" {
            let hash = rejection.schema_hash.as_ref().unwrap();
            assert_eq!(hash.len(), 64);
            assert!(hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        }
        assert!(proof.candidates.is_empty());
        assert!(jstr(proof).len() < 4096);
        let retained = jstr(&result);
        assert!(!retained.contains(private_marker));
        assert!(!retained.contains("instancePath"));
        assert!(!retained.contains("schemaPath"));
        let pub_view = jstr(&public_composio_watch_probe_result(&result));
        assert!(!pub_view.contains("rejection"));
        assert!(!pub_view.contains("schemaHash"));
        if reason == "argument_validation" {
            assert_eq!(rejection.root.unknown_required, Some(true));
            assert!(rejection.root.required_array);
            assert!(rejection.compatibility.queries_array);
            assert!(rejection.compatibility.generate_id_boolean);
        }
        if reason == "argument_shape" {
            assert!(!rejection.compatibility.queries_array);
        }
    }
}

/// ts: a refreshed GetSchemas rejection identifies its stage without retaining unknown required names
#[tokio::test]
async fn a_refreshed_get_schemas_rejection_identifies_its_stage_without_retaining_unknown_required_names() {
    let private_marker = "private-name-not-retained";
    let mut h = TestHarness::new();
    let lists = Arc::new(Mutex::new(0usize));
    let l = lists.clone();
    h.on_list = Some(Arc::new(move |_, _| {
        let mut count = l.lock().unwrap();
        *count += 1;
        let tools = if *count == 1 {
            metadata()
        } else {
            metadata()
                .into_iter()
                .map(|mut t| {
                    if t.get("name").and_then(Value::as_str) == Some(SCHEMAS) {
                        let mut gs = get_schema();
                        gs.as_object_mut().unwrap().insert("required", json!(["tool_slugs", private_marker]));
                        t.as_object_mut().unwrap().insert("inputSchema", gs);
                    }
                    t
                })
                .collect()
        };
        Ok(ComposioWatchProbePage { tools, next_cursor: None })
    }));
    let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
    assert_eq!(h.call_tools(), vec![SEARCH]);
    assert_eq!(result.code, "unsupported_meta_schema");
    let rej = result.private_proof.as_ref().unwrap().rejection.as_ref().unwrap();
    assert_eq!(rej.tool, SCHEMAS);
    assert_eq!(rej.stage, "schemas_arguments");
    assert_eq!(rej.reason, "argument_validation");
    assert_eq!(rej.keyword.as_deref(), Some("required"));
    assert_eq!(rej.root.unknown_required, Some(true));
    assert!(!jstr(&result).contains(private_marker));
}

/// ts: unsupported schema dialects remain fixed diagnostics and never enable unsupported meta schemas
#[tokio::test]
async fn unsupported_schema_dialects_remain_fixed_diagnostics_and_never_enable_unsupported_meta_schemas() {
    for (uri, dialect) in [
        ("https://json-schema.org/draft/2019-09/schema", "draft-2019-09"),
        ("https://json-schema.org/draft/2020-12/schema", "draft-2020-12"),
        ("https://private-account.example/schema?credential=never-retain", "other"),
    ] {
        let h = TestHarness::new();
        let mut s = search_schema();
        s.as_object_mut().unwrap().insert("$schema", Value::from(uri));
        h.tools.lock().unwrap()[0].as_object_mut().unwrap().insert("inputSchema", s);
        let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        assert_eq!(result.code, "unsupported_meta_schema");
        assert!(h.calls().is_empty());
        let rej = result.private_proof.as_ref().unwrap().rejection.as_ref().unwrap();
        assert_eq!(rej.keyword.as_deref(), Some("$schema"));
        assert_eq!(rej.root.dialect, dialect);
        assert!(!jstr(&result).contains(uri));
    }
}

/// ts: both metadata tools accept only canonical root draft-07 annotations through the existing schema subset
#[tokio::test]
async fn both_metadata_tools_accept_only_canonical_root_draft_07_annotations_through_the_existing_schema_subset() {
    for uri in [
        "http://json-schema.org/draft-07/schema",
        "http://json-schema.org/draft-07/schema#",
        "https://json-schema.org/draft-07/schema",
        "https://json-schema.org/draft-07/schema#",
    ] {
        let h = TestHarness::new();
        for tool in h.tools.lock().unwrap().iter_mut() {
            let name = tool.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
            if name == SEARCH || name == SCHEMAS {
                tool.as_object_mut()
                    .unwrap()
                    .get_mut("inputSchema")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("$schema", Value::from(uri));
            }
        }
        let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Both)).await;
        assert_eq!(result.code, "account_routing_unverified");
        assert!(!result.available);
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
        assert_eq!(h.list_count(), 2);
        assert_eq!(
            h.calls()[1].1.get("tool_slugs").unwrap(),
            &json!(["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_EVENTS_LIST"])
        );
        assert!(result.private_proof.as_ref().unwrap().rejection.is_none());
        assert!(!jstr(&result).contains(uri));
    }
}

/// ts: root draft-07 does not permit nested dialects, references, identifiers, regular expressions or formats
#[tokio::test]
async fn root_draft_07_does_not_permit_nested_dialects_references_identifiers_regular_expressions_or_formats() {
    for tool_name in [SEARCH, SCHEMAS] {
        for (k, v) in [
            ("$schema", json!("http://json-schema.org/draft-07/schema#")),
            ("$ref", json!("https://private.invalid/schema?account=never-retain")),
            ("$ref", json!("#/definitions/private")),
            ("$id", json!("https://private.invalid/schema")),
            ("pattern", json!("(a+)+$")),
            ("format", json!("private-custom-format")),
        ] {
            let h = TestHarness::new();
            let mut schema = if tool_name == SEARCH { search_schema() } else { get_schema() };
            schema.as_object_mut().unwrap().insert("$schema", Value::from("https://json-schema.org/draft-07/schema#"));
            let mut nested = Object::new();
            nested.insert("type", Value::from("string"));
            nested.insert(k, v.clone());
            schema
                .as_object_mut()
                .unwrap()
                .get_mut("properties")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("private_nested_field", Value::Object(nested));
            for tool in h.tools.lock().unwrap().iter_mut() {
                if tool.get("name").and_then(Value::as_str) == Some(tool_name) {
                    tool.as_object_mut().unwrap().insert("inputSchema", schema.clone());
                }
            }
            let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
            assert_eq!(result.code, "unsupported_meta_schema");
            assert!(h.calls().is_empty());
            let rej = result.private_proof.as_ref().unwrap().rejection.as_ref().unwrap();
            assert_eq!(rej.tool, tool_name);
            assert_eq!(rej.reason, "unsupported_keyword");
            assert_eq!(rej.root.dialect, "draft-07");
            assert!(!jstr(&result).contains("private.invalid"));
        }
    }
}

/// ts: draft-07 compatibility refuses lookalike root URIs and rechecks dialect drift before GetSchemas
#[tokio::test]
async fn draft_07_compatibility_refuses_lookalike_root_uris_and_rechecks_dialect_drift_before_get_schemas() {
    for uri in [
        "http://json-schema.org/draft-07/schema?account=private",
        "https://json-schema.org/draft-07/schema/",
        "https://json-schema.org.evil.invalid/draft-07/schema#",
    ] {
        let h = TestHarness::new();
        let mut s = search_schema();
        s.as_object_mut().unwrap().insert("$schema", Value::from(uri));
        h.tools.lock().unwrap()[0].as_object_mut().unwrap().insert("inputSchema", s);
        let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        assert_eq!(result.code, "unsupported_meta_schema");
        assert!(h.calls().is_empty());
        assert_eq!(result.private_proof.as_ref().unwrap().rejection.as_ref().unwrap().root.dialect, "other");
    }
    let mut h = TestHarness::new();
    let lists = Arc::new(Mutex::new(0usize));
    let l = lists.clone();
    h.on_list = Some(Arc::new(move |_, _| {
        let mut count = l.lock().unwrap();
        *count += 1;
        let cur = *count;
        let tools = metadata()
            .into_iter()
            .map(|mut tool| {
                let name = tool.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                if name == SEARCH || name == SCHEMAS {
                    let uri = if cur == 1 || name == SEARCH {
                        "https://json-schema.org/draft-07/schema#"
                    } else {
                        "https://json-schema.org/draft/2020-12/schema"
                    };
                    tool.as_object_mut()
                        .unwrap()
                        .get_mut("inputSchema")
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .insert("$schema", Value::from(uri));
                }
                tool
            })
            .collect();
        Ok(ComposioWatchProbePage { tools, next_cursor: None })
    }));
    let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
    assert_eq!(result.code, "unsupported_meta_schema");
    assert_eq!(h.call_tools(), vec![SEARCH]);
    let rej = result.private_proof.as_ref().unwrap().rejection.as_ref().unwrap();
    assert_eq!(rej.tool, SCHEMAS);
    assert_eq!(rej.stage, "refreshed_inventory");
    assert_eq!(rej.root.dialect, "draft-2020-12");
}

/// ts: response diagnostics distinguish MCP, action and data gates for both permitted operations without retaining values
#[tokio::test]
async fn response_diagnostics_distinguish_mcp_action_and_data_gates_for_both_permitted_operations_without_retaining_values()
 {
    let marker = "private-response-schema-account-session-credential-and-unknown-key";
    let mut missing_success_data = Object::new();
    missing_success_data.insert(marker, Value::from(marker));
    let cases = [
        ("non-object response", json!(marker), "invalid_response", "response", "expected_object"),
        (
            "multiple MCP parts",
            json!({ "content": [{ "type": "text", "text": marker }, { "type": "text", "text": marker }] }),
            "tool_failed",
            "mcp_json",
            "mcp_json_rejected",
        ),
        (
            "non-JSON MCP text",
            json!({ "content": [{ "type": "text", "text": marker }] }),
            "tool_failed",
            "mcp_json",
            "mcp_json_rejected",
        ),
        (
            "primitive MCP JSON",
            json!({ "content": [{ "type": "text", "text": jstr(&marker) }] }),
            "tool_failed",
            "mcp_json",
            "mcp_json_rejected",
        ),
        (
            "MCP error",
            json!({ "isError": true, "content": [{ "type": "text", "text": marker }] }),
            "tool_failed",
            "mcp_json",
            "mcp_json_rejected",
        ),
        (
            "conflicting MCP representations",
            json!({ "content": [{ "type": "text", "text": r#"{"successful":true,"data":{}}"# }], "structuredContent": { "successful": false, "error": marker } }),
            "tool_failed",
            "mcp_json",
            "mcp_json_rejected",
        ),
        (
            "missing action success",
            json!({ "success": true, "data": Value::Object(missing_success_data) }),
            "tool_failed",
            "successful",
            "action_unsuccessful",
        ),
        (
            "action error",
            json!({ "successful": true, "error": marker, "data": {} }),
            "tool_failed",
            "error",
            "reported_error",
        ),
        (
            "non-object action data",
            json!({ "content": [], "structuredContent": { "successful": true, "data": [marker] } }),
            "invalid_response",
            "data",
            "expected_object",
        ),
    ];
    for target_tool in [ComposioWatchProbeTool::Search, ComposioWatchProbeTool::Schemas] {
        for (name, reply, code, field, reason) in &cases {
            let mut h = TestHarness::new();
            let r = reply.clone();
            h.on_call = Some(Arc::new(move |tool, args, _| {
                if tool == target_tool {
                    Ok(r.clone())
                } else {
                    Ok(match tool {
                        ComposioWatchProbeTool::Search => search_response(args),
                        ComposioWatchProbeTool::Schemas => schema_response(args),
                    })
                }
            }));
            let result = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
            let proof = result.private_proof.as_ref().unwrap();
            let diagnostic = proof.response_rejection.as_ref().unwrap();
            assert_eq!(result.code, *code, "{}/{name}", target_tool.as_str());
            assert!(!result.available);
            assert_eq!(diagnostic.tool, target_tool.as_str());
            assert_eq!(
                diagnostic.stage,
                if target_tool == ComposioWatchProbeTool::Search { "search_response" } else { "get_schemas_response" }
            );
            assert_eq!(diagnostic.field, *field);
            assert_eq!(diagnostic.reason, *reason);
            assert_eq!(
                aiden_json::to_value(&diagnostic.calls).unwrap(),
                json!({
                    "searchStarted": true,
                    "searchReturned": true,
                    "schemasStarted": target_tool == ComposioWatchProbeTool::Schemas,
                    "schemasReturned": target_tool == ComposioWatchProbeTool::Schemas
                })
            );
            assert_eq!(
                aiden_json::to_value(&diagnostic.inventory).unwrap(),
                json!({ "initialComplete": true, "refreshedComplete": target_tool == ComposioWatchProbeTool::Schemas })
            );
            assert!(proof.account_declarations.executor);
            assert!(proof.candidates.is_empty());
            let retained = jstr(&result);
            assert!(!retained.contains(marker));
            assert!(retained.len() < 32 * 1024);
            let mut pub_keys: Vec<String> = aiden_json::to_value(&public_composio_watch_probe_result(&result))
                .unwrap()
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            pub_keys.sort();
            assert_eq!(pub_keys, vec!["available", "checkedAt", "code", "message", "status"]);
            if *name == "non-JSON MCP text" {
                assert_eq!(diagnostic.envelope.as_ref().unwrap().first_content.as_ref().unwrap().text_json, "invalid");
            }
            if *name == "primitive MCP JSON" {
                assert_eq!(diagnostic.envelope.as_ref().unwrap().first_content.as_ref().unwrap().text_json, "valid");
                assert_eq!(diagnostic.value.as_ref().unwrap().value_type, "string");
            }
            if *name == "missing action success" {
                let action = diagnostic.action.as_ref().unwrap();
                assert_eq!(action.successful.value_type, "missing");
                assert_eq!(
                    aiden_json::to_value(&action.success).unwrap(),
                    json!({ "type": "boolean", "boolean": true })
                );
            }
        }
    }
}

/// ts: Search rejection diagnostics identify strict field, completeness and connection gates with closed type/count facts
#[tokio::test]
async fn search_rejection_diagnostics_identify_strict_field_completeness_and_connection_gates_with_closed_type_count_facts()
 {
    type MutFn = fn(&mut Object);
    let cases: Vec<(&str, MutFn, &str, &str, &str, &str)> = vec![
        (
            "missing results",
            |d| {
                d.remove("results");
            },
            "results",
            "search_response",
            "expected_array",
            "invalid_response",
        ),
        (
            "results count",
            |d| {
                d.insert("results", json!([]));
            },
            "results",
            "search_response",
            "unexpected_count",
            "invalid_response",
        ),
        (
            "schema map shape",
            |d| {
                d.insert("tool_schemas", json!([]));
            },
            "tool_schemas",
            "search_response",
            "expected_object",
            "invalid_response",
        ),
        (
            "schema map limit",
            |d| {
                let mut m = Object::new();
                for i in 0..65 {
                    m.insert(format!("private-{i}"), json!({}));
                }
                d.insert("tool_schemas", Value::Object(m));
            },
            "tool_schemas",
            "search_response",
            "limit",
            "limit_exceeded",
        ),
        (
            "connection list shape",
            |d| {
                d.insert("toolkit_connection_statuses", json!({}));
            },
            "toolkit_connection_statuses",
            "search_response",
            "expected_array",
            "invalid_response",
        ),
        (
            "connection list limit",
            |d| {
                d.insert("toolkit_connection_statuses", Value::Array(vec![json!({}); 17]));
            },
            "toolkit_connection_statuses",
            "search_response",
            "unexpected_count",
            "invalid_response",
        ),
        (
            "missing time",
            |d| {
                d.remove("time_info");
            },
            "time_info",
            "search_response",
            "expected_object",
            "invalid_response",
        ),
        (
            "guidance shape",
            |d| {
                d.insert("next_steps_guidance", json!({}));
            },
            "next_steps_guidance",
            "search_response",
            "expected_array",
            "invalid_response",
        ),
        (
            "guidance element",
            |d| {
                d.insert("next_steps_guidance", json!([null]));
            },
            "next_steps_guidance",
            "search_response",
            "expected_string",
            "invalid_response",
        ),
        (
            "session shape",
            |d| {
                d.insert("session", json!([]));
            },
            "session",
            "search_response",
            "expected_object",
            "invalid_response",
        ),
        (
            "session ID",
            |d| {
                d.get_mut("session").unwrap().as_object_mut().unwrap().insert("id", json!(""));
            },
            "session.id",
            "search_response",
            "invalid_text",
            "invalid_response",
        ),
        (
            "session generation",
            |d| {
                d.get_mut("session").unwrap().as_object_mut().unwrap().insert("generate_id", json!("private-value"));
            },
            "session.generate_id",
            "search_response",
            "expected_boolean",
            "invalid_response",
        ),
        (
            "session instructions",
            |d| {
                d.get_mut("session").unwrap().as_object_mut().unwrap().remove("instructions");
            },
            "session.instructions",
            "search_response",
            "expected_string",
            "invalid_response",
        ),
        (
            "time text",
            |d| {
                d.get_mut("time_info").unwrap().as_object_mut().unwrap().insert("current_time_utc", Value::Null);
            },
            "time_info.current_time_utc",
            "search_response",
            "expected_string",
            "invalid_response",
        ),
        (
            "time integer",
            |d| {
                d.get_mut("time_info")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("current_time_utc_epoch_seconds", json!(1.5));
            },
            "time_info.current_time_utc_epoch_seconds",
            "search_response",
            "expected_integer",
            "invalid_response",
        ),
        (
            "time message",
            |d| {
                d.get_mut("time_info").unwrap().as_object_mut().unwrap().insert("message", Value::Null);
            },
            "time_info.message",
            "search_response",
            "expected_string",
            "invalid_response",
        ),
        (
            "result shape",
            |d| {
                d.insert("results", json!([null]));
            },
            "result",
            "results",
            "expected_object",
            "invalid_response",
        ),
        (
            "result index",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("index", json!(0));
            },
            "result.index",
            "results",
            "unexpected_value",
            "invalid_response",
        ),
        (
            "result use case",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0].as_object_mut().unwrap().remove("use_case");
            },
            "result.use_case",
            "results",
            "expected_string",
            "invalid_response",
        ),
        (
            "result toolkit list",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("toolkits", json!({}));
            },
            "result.toolkits",
            "results",
            "expected_array",
            "invalid_response",
        ),
        (
            "result reasoning",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("reasoning", Value::Null);
            },
            "result.reasoning",
            "results",
            "expected_string",
            "invalid_response",
        ),
        (
            "result difficulty",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("task_difficulty", Value::Null);
            },
            "result.task_difficulty",
            "results",
            "expected_string",
            "invalid_response",
        ),
        (
            "result error",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("error", json!("private-value"));
            },
            "result.error",
            "results",
            "reported_error",
            "invalid_response",
        ),
        (
            "primary slug list",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("primary_tool_slugs", json!({}));
            },
            "result.primary_tool_slugs",
            "results",
            "expected_array",
            "invalid_response",
        ),
        (
            "related slug list",
            |d| {
                d.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("related_tool_slugs", json!([""]));
            },
            "result.related_tool_slugs",
            "results",
            "invalid_text",
            "invalid_response",
        ),
        (
            "missing candidate definition",
            |d| {
                d.insert("tool_schemas", json!({}));
            },
            "tool_schemas",
            "results",
            "missing_definition",
            "invalid_response",
        ),
        (
            "connection shape",
            |d| {
                d.insert("toolkit_connection_statuses", json!([null]));
            },
            "connection",
            "connections",
            "expected_object",
            "invalid_response",
        ),
        (
            "connection toolkit",
            |d| {
                d.get_mut("toolkit_connection_statuses").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("toolkit", json!(1));
            },
            "connection.toolkit",
            "connections",
            "expected_string",
            "invalid_response",
        ),
        (
            "duplicate connection",
            |d| {
                let c = d.get("toolkit_connection_statuses").unwrap().as_array().unwrap()[0].clone();
                d.insert("toolkit_connection_statuses", json!([c.clone(), c]));
            },
            "connection.toolkit",
            "connections",
            "duplicate",
            "invalid_response",
        ),
        (
            "connection active state",
            |d| {
                d.get_mut("toolkit_connection_statuses").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("has_active_connection", json!("private-value"));
            },
            "connection.has_active_connection",
            "connections",
            "expected_boolean",
            "invalid_response",
        ),
        (
            "connection detail shape",
            |d| {
                d.get_mut("toolkit_connection_statuses").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("connection_details", json!([]));
            },
            "connection.connection_details",
            "connections",
            "expected_object",
            "invalid_response",
        ),
        (
            "connection description",
            |d| {
                d.get_mut("toolkit_connection_statuses").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .remove("description");
            },
            "connection.description",
            "connections",
            "expected_string",
            "invalid_response",
        ),
        (
            "connection status message",
            |d| {
                d.get_mut("toolkit_connection_statuses").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("status_message", Value::Null);
            },
            "connection.status_message",
            "connections",
            "expected_string",
            "invalid_response",
        ),
        (
            "partial response",
            |d| {
                d.insert("next_page_token", json!("private-value"));
            },
            "next_page_token",
            "search_response",
            "incomplete",
            "invalid_response",
        ),
    ];
    for (name, change, field, stage, reason, code) in cases {
        let mut h = TestHarness::new();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut value = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Search {
                change(value.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap());
            }
            Ok(value)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        let diagnostic = inspected.private_proof.as_ref().unwrap().response_rejection.as_ref().unwrap();
        assert_eq!(inspected.code, code, "{name}");
        assert!(!inspected.available);
        assert_eq!(diagnostic.stage, stage, "{name}");
        assert_eq!(diagnostic.field, field, "{name}");
        assert_eq!(diagnostic.reason, reason, "{name}");
        assert_eq!(h.call_tools(), vec![SEARCH]);
        assert!(!diagnostic.calls.schemas_started);
        let s = jstr(&inspected);
        assert!(!s.contains("private-value"));
        assert!(!s.contains("private-0"));
        if name == "missing results" {
            let data = diagnostic.data.as_ref().unwrap();
            assert_eq!(data.results.value_type, "missing");
            assert_eq!(data.session.value_type, "object");
            assert_eq!(
                aiden_json::to_value(&data.toolkit_connection_statuses).unwrap(),
                json!({ "type": "array", "count": 2 })
            );
        }
        if name == "time integer" {
            assert_eq!(
                aiden_json::to_value(diagnostic.value.as_ref().unwrap()).unwrap(),
                json!({ "type": "number", "safeInteger": false })
            );
        }
        if name == "session generation" {
            assert_eq!(
                diagnostic.entry.as_ref().unwrap().get("instructions").unwrap().get("type").unwrap(),
                &json!("string")
            );
        }
    }
}

/// ts: GetSchemas diagnostics distinguish incomplete definitions and schema shapes after both metadata reads
#[tokio::test]
async fn get_schemas_diagnostics_distinguish_incomplete_definitions_and_schema_shapes_after_both_metadata_reads() {
    type MutFn = fn(&mut Object);
    let cases: Vec<(&str, MutFn, &str, &str, &str)> = vec![
        (
            "action data success",
            |d| {
                d.insert("success", json!(false));
            },
            "success",
            "unexpected_value",
            "schemas_incomplete",
        ),
        (
            "missing schemas",
            |d| {
                d.insert("not_found", json!(["private-value"]));
            },
            "not_found",
            "missing_definition",
            "schemas_incomplete",
        ),
        (
            "missing list shape",
            |d| {
                d.insert("not_found", json!({}));
            },
            "not_found",
            "expected_array",
            "invalid_response",
        ),
        (
            "definitions shape",
            |d| {
                d.insert("tool_schemas", json!([]));
            },
            "tool_schemas",
            "expected_object",
            "invalid_response",
        ),
        (
            "definitions count",
            |d| {
                d.insert("tool_schemas", json!({}));
            },
            "tool_schemas",
            "unexpected_count",
            "schemas_incomplete",
        ),
        (
            "different definition",
            |d| {
                let def = d.get("tool_schemas").unwrap().get("GMAIL_FETCH_EMAILS").unwrap().clone();
                d.insert("tool_schemas", json!({ "private-value": def }));
            },
            "tool_schemas",
            "unexpected_definition",
            "schemas_incomplete",
        ),
        (
            "definition shape",
            |d| {
                d.get_mut("tool_schemas").unwrap().as_object_mut().unwrap().insert("GMAIL_FETCH_EMAILS", Value::Null);
            },
            "definition",
            "expected_object",
            "invalid_response",
        ),
        (
            "different slug",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("tool_slug", json!("private-value"));
            },
            "definition.tool_slug",
            "unexpected_value",
            "schemas_incomplete",
        ),
        (
            "different toolkit",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("toolkit", json!("private-value"));
            },
            "definition.toolkit",
            "unexpected_value",
            "schemas_incomplete",
        ),
        (
            "partial definition",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("hasFullSchema", json!(false));
            },
            "definition.hasFullSchema",
            "incomplete",
            "schemas_incomplete",
        ),
        (
            "reference definition",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("schemaRef", json!({ "private-value": "private-value" }));
            },
            "definition.schemaRef",
            "incomplete",
            "schemas_incomplete",
        ),
        (
            "input shape",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("input_schema", json!([]));
            },
            "input_schema",
            "expected_object",
            "invalid_response",
        ),
        (
            "input type",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("input_schema")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("type", json!("private-value"));
            },
            "input_schema.type",
            "unexpected_value",
            "invalid_response",
        ),
        (
            "missing properties",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("input_schema")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("properties");
            },
            "input_schema.properties",
            "expected_object",
            "invalid_response",
        ),
        (
            "properties shape",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("input_schema")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("properties", json!([]));
            },
            "input_schema.properties",
            "expected_object",
            "invalid_response",
        ),
        (
            "output shape",
            |d| {
                d.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("output_schema", json!([]));
            },
            "output_schema",
            "expected_object",
            "invalid_response",
        ),
    ];
    for (name, change, field, reason, code) in cases {
        let mut h = TestHarness::new();
        h.on_call = Some(Arc::new(move |tool, args, _| {
            let mut value = match tool {
                ComposioWatchProbeTool::Search => search_response(args),
                ComposioWatchProbeTool::Schemas => schema_response(args),
            };
            if tool == ComposioWatchProbeTool::Schemas {
                change(value.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap());
            }
            Ok(value)
        }));
        let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
        let diagnostic = inspected.private_proof.as_ref().unwrap().response_rejection.as_ref().unwrap();
        assert_eq!(inspected.code, code, "{name}");
        assert!(!inspected.available);
        assert_eq!(diagnostic.stage, "schemas", "{name}");
        assert_eq!(diagnostic.field, field, "{name}");
        assert_eq!(diagnostic.reason, reason, "{name}");
        assert_eq!(
            aiden_json::to_value(&diagnostic.calls).unwrap(),
            json!({ "searchStarted": true, "searchReturned": true, "schemasStarted": true, "schemasReturned": true })
        );
        assert_eq!(
            aiden_json::to_value(&diagnostic.inventory).unwrap(),
            json!({ "initialComplete": true, "refreshedComplete": true })
        );
        assert_eq!(h.call_tools(), vec![SEARCH, SCHEMAS]);
        assert!(inspected.private_proof.as_ref().unwrap().candidates.is_empty());
        let s = jstr(&inspected);
        assert!(!s.contains("private-value"));
        assert!(!s.contains("private-session-fixture"));
    }
}

/// ts: response diagnostics publish only declarations from a completed inventory and do not infer account semantics
#[tokio::test]
async fn response_diagnostics_publish_only_declarations_from_a_completed_inventory_and_do_not_infer_account_semantics()
{
    let mut h = TestHarness::new();
    h.tools.lock().unwrap()[2].as_object_mut().unwrap().insert(
        "inputSchema",
        json!({
            "type": "object",
            "properties": {
                "tools": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": { "connected_account_id": { "type": "string" } }
                    }
                }
            }
        }),
    );
    h.on_call = Some(Arc::new(|_, _, _| Ok(json!({ "successful": true, "data": {} }))));
    let inspected = inspect_composio_watch_schemas(&h, opts(ComposioWatchProbeKind::Email)).await;
    assert_eq!(inspected.code, "invalid_response");
    assert!(!inspected.available);
    let proof = inspected.private_proof.as_ref().unwrap();
    assert_eq!(
        aiden_json::to_value(&proof.account_declarations).unwrap(),
        json!({ "executor": false, "executorItem": true, "upstream": false })
    );
    assert_eq!(
        aiden_json::to_value(&proof.response_rejection.as_ref().unwrap().inventory).unwrap(),
        json!({ "initialComplete": true, "refreshedComplete": false })
    );
    assert_eq!(
        aiden_json::to_value(&proof.active_connection_reported).unwrap(),
        json!({ "email": false, "calendar": false })
    );
}
