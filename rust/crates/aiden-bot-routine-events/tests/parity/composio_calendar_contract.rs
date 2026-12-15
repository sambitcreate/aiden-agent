//! port-of: main/services/bot-routine-events/composio-calendar-contract.test.ts

use aiden_bot_routine_events::composio_calendar_contract::{
    CALENDAR_SCHEMA_SLUGS, ComposioCalendarContractError, VerifiedCalendarContract, build_calendar_schemas_request,
    build_calendar_search_request, verify_calendar_contract,
};
use aiden_bot_routine_events::composio_calendar_output_compatibility::calendar_output_validation_copy;
use aiden_bot_routine_events::composio_calendar_output_schema::normalize_composio_calendar_output_schema;
use aiden_bot_routine_events::composio_calendar_page_diagnostics::composio_calendar_page_shape_facts;
use aiden_bot_routine_events::connector_watch_composio::ComposioCalendarRead;
use aiden_bot_routine_events::connector_watch_composio_probe::{
    ComposioWatchSchemaCompileFacts, compile_composio_watch_input_schema,
};
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Object, Value, json};

use crate::support::{synthetic_calendar_executor, synthetic_calendar_metadata, synthetic_calendar_schemas};

fn jget<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    let mut cur = value;
    for key in path {
        cur = cur.get(key).unwrap_or_else(|| panic!("missing key {key} in {cur:?}"));
    }
    cur
}

fn jget_mut<'a>(value: &'a mut Value, path: &[&str]) -> &'a mut Value {
    let mut cur = value;
    for key in path {
        cur = cur.as_object_mut().unwrap().get_mut(*key).unwrap_or_else(|| panic!("missing key {key}"));
    }
    cur
}

fn jset(value: &mut Value, path: &[&str], val: Value) {
    let (last, parent) = path.split_last().unwrap();
    let target = jget_mut(value, parent);
    target.as_object_mut().unwrap().insert((*last).to_owned(), val);
}

fn jstr<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

fn reverse_object_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> =
                map.iter().map(|(k, v)| (k.clone(), reverse_object_keys(v))).collect();
            entries.reverse();
            let mut out = Object::new();
            for (k, v) in entries {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(reverse_object_keys).collect()),
        other => other.clone(),
    }
}

fn set_output_schema(schemas: &mut Value, slug: &str, schema: Value) {
    jset(schemas, &["data", "tool_schemas", slug, "output_schema"], schema);
}

fn list_calendars_read(account_id: &str) -> ComposioCalendarRead {
    ComposioCalendarRead::ListCalendars { account_id: account_id.to_owned(), page_token: None }
}

fn list_events_read(account_id: &str, calendar_id: &str, time_min: &str, time_max: &str) -> ComposioCalendarRead {
    ComposioCalendarRead::ListEvents {
        account_id: account_id.to_owned(),
        calendar_id: calendar_id.to_owned(),
        time_min: time_min.to_owned(),
        time_max: time_max.to_owned(),
        timezone: "UTC".to_owned(),
        page_token: None,
    }
}

fn get_event_read(account_id: &str, calendar_id: &str, event_id: &str) -> ComposioCalendarRead {
    ComposioCalendarRead::GetEvent {
        account_id: account_id.to_owned(),
        calendar_id: calendar_id.to_owned(),
        event_id: event_id.to_owned(),
        timezone: "UTC".to_owned(),
    }
}

fn local_output(output: Value) -> (Value, Result<VerifiedCalendarContract, ComposioCalendarContractError>) {
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(&mut schemas, CALENDAR_SCHEMA_SLUGS[0], output);
    let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None);
    (schemas, verified)
}

fn used_and_unused_annotation_schema(annotation: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "one": { "$ref": "#/$defs/Text" },
            "two": { "$ref": "#/$defs/Text" }
        },
        "$defs": {
            "Text": { "type": "string", "examples": [annotation] },
            "Unused": {
                "type": "object",
                "properties": {
                    "one": { "$ref": "#/$defs/Text" },
                    "two": { "$ref": "#/$defs/Text" }
                }
            }
        }
    })
}

/// ts: contract validates all three fixed read schemas and one account-selected executor item
#[test]
fn contract_validates_all_three_fixed_read_schemas_and_one_account_selected_executor_item() {
    let metadata = synthetic_calendar_metadata();
    let search_req = build_calendar_search_request(&metadata).unwrap();
    assert_eq!(jget(&search_req, &["queries"]).as_array().unwrap().len(), 1);
    let schemas_req = build_calendar_schemas_request(&metadata, Some("chosen-session")).unwrap();
    assert_eq!(
        schemas_req,
        json!({
            "tool_slugs": CALENDAR_SCHEMA_SLUGS,
            "include": ["input_schema", "output_schema"],
            "session_id": "chosen-session"
        })
    );
    let verified = verify_calendar_contract(&metadata, &synthetic_calendar_schemas(), None).unwrap();
    let request = verified
        .request(
            &get_event_read("actual-account", "actual-calendar@example.test", "actual-event"),
            Some("chosen-session"),
        )
        .unwrap();
    let tools = jget(&request, &["tools"]).as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(jget(&tools[0], &["account"]), &json!("actual-account"));
    assert_eq!(jget(&tools[0], &["tool_slug"]), &json!("GOOGLECALENDAR_EVENTS_GET"));
    assert_eq!(jget(&tools[0], &["arguments", "event_id"]), &json!("actual-event"));
    assert_eq!(jget(&request, &["session_id"]), &json!("chosen-session"));
    assert_eq!(jget(&request, &["sync_response_to_workbench"]), &json!(false));
    assert_eq!(verified.contract.executor_schema_hash.len(), 64);
    assert!(verified.contract.executor_schema_hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
}

/// ts: current schema drift refuses saved contract while key order alone is harmless
#[test]
fn current_schema_drift_refuses_saved_contract_while_key_order_alone_is_harmless() {
    let metadata = synthetic_calendar_metadata();
    let mut schemas = synthetic_calendar_schemas();
    let first = verify_calendar_contract(&metadata, &schemas, None).unwrap();
    let reordered = reverse_object_keys(&schemas);
    assert_eq!(
        verify_calendar_contract(&metadata, &reordered, Some(&first.contract)).unwrap().contract,
        first.contract
    );
    jset(
        &mut schemas,
        &["data", "tool_schemas", "GOOGLECALENDAR_EVENTS_GET", "output_schema", "properties", "error"],
        json!({ "type": "string", "maxLength": 50 }),
    );
    let err = verify_calendar_contract(&metadata, &schemas, Some(&first.contract)).err().unwrap();
    assert!(err.to_string().contains("current read contract"));
}

/// The hashes `verifyCalendarContract` in TypeScript gives the same schemas, so a saved watch
/// still matches its contract after moving to this app.
#[test]
fn contract_hashes_match_the_ones_already_saved_with_watches() {
    let mut metadata = synthetic_calendar_metadata();
    let schemas = synthetic_calendar_schemas();
    let contract = |metadata: &[BotMcpRemoteTool]| {
        aiden_json::to_value(&verify_calendar_contract(metadata, &schemas, None).unwrap().contract).unwrap()
    };
    let expected = |executor: &str| {
        json!({
            "revision": "composio-calendar-v1",
            "executorSchemaHash": executor,
            "readSchemaHashes": {
                "listCalendars": "c3a2509a210f73e072c1fd164f66c7026eaa0a23a6782004d26ff915da268211",
                "listEvents": "895bd6dfa3247aeff65380823b03ded7312c83cf12d41c6828eb6a9a13defd95",
                "getEvent": "2970b4187660d7e2a4da708dfd08c2e9cfdfa21b78b722e5017f0eed6d1ad402"
            }
        })
    };
    let declared = "36b5d1921b5699ddde52e7d394f3f7c05bffd0192f24a8f19d62ae091d4531f4";
    assert_eq!(contract(&metadata), expected(declared));
    metadata[2].output_schema = None;
    let host = "d152b105a7eefbc702a75e3eb58fd81e4be4c71931b955b8959f572f6afd9c3f";
    assert_eq!(contract(&metadata), expected(host));
}

/// ts: missing read-only metadata, duplicate tools and an absent item selector fail closed
#[test]
fn missing_read_only_metadata_duplicate_tools_and_an_absent_item_selector_fail_closed() {
    for hint in [Some(false), None] {
        let mut metadata = synthetic_calendar_metadata();
        metadata[0].annotations = Some(match hint {
            None => json!({}),
            Some(flag) => json!({ "readOnlyHint": flag }),
        });
        assert!(build_calendar_search_request(&metadata).is_err());
    }
    let mut duplicated = synthetic_calendar_metadata();
    duplicated.push(duplicated[0].clone());
    assert!(build_calendar_search_request(&duplicated).is_err());

    let mut metadata = synthetic_calendar_metadata();
    jget_mut(metadata[2].input_schema.as_mut().unwrap(), &["properties", "tools", "items", "properties"])
        .as_object_mut()
        .unwrap()
        .remove("account");
    assert!(verify_calendar_contract(&metadata, &synthetic_calendar_schemas(), None).is_err());
}

/// ts: remote references, unfamiliar dialects, regex and unsupported argument constraints do not execute
#[test]
fn remote_references_unfamiliar_dialects_regex_and_unsupported_argument_constraints_do_not_execute() {
    for (key, value) in [
        ("$ref", json!("https://example.test/schema")),
        ("$schema", json!("https://json-schema.org/draft/2020-12/schema")),
        ("pattern", json!("(a+)+$")),
    ] {
        let mut metadata = synthetic_calendar_metadata();
        metadata[0].input_schema.as_mut().unwrap().as_object_mut().unwrap().insert(key.to_owned(), value);
        assert!(build_calendar_search_request(&metadata).is_err());
    }
    let mut schemas = synthetic_calendar_schemas();
    jget_mut(&mut schemas, &["data", "tool_schemas", "GOOGLECALENDAR_EVENTS_GET", "input_schema", "required"])
        .as_array_mut()
        .unwrap()
        .push(json!("not_supported_by_curated_read"));
    let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap();
    assert!(verified.request(&get_event_read("account", "calendar@example.test", "event"), None).is_err());
}

/// ts: incomplete/full-schema claims, wrong namespaces and missing GET cannot become a contract
#[test]
fn incomplete_full_schema_claims_wrong_namespaces_and_missing_get_cannot_become_a_contract() {
    let mutations: [fn(&mut Value); 4] = [
        |schemas| {
            jget_mut(schemas, &["data", "tool_schemas"]).as_object_mut().unwrap().remove("GOOGLECALENDAR_EVENTS_GET");
        },
        |schemas| {
            jset(schemas, &["data", "tool_schemas", "GOOGLECALENDAR_EVENTS_GET", "hasFullSchema"], json!(false));
        },
        |schemas| {
            jset(schemas, &["data", "tool_schemas", "GOOGLECALENDAR_EVENTS_GET", "toolkit"], json!("Google Calendar"));
        },
        |schemas| {
            jset(schemas, &["data", "remote_file_info"], json!({ "path": "data elsewhere" }));
        },
    ];
    for mutate in mutations {
        let mut schemas = synthetic_calendar_schemas();
        mutate(&mut schemas);
        assert!(verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).is_err());
    }
}

/// ts: malicious inventory accessors are never run
#[test]
fn malicious_inventory_accessors_are_never_run() {
    let invalid_tool = BotMcpRemoteTool {
        name: "COMPOSIO_SEARCH_TOOLS".into(),
        description: None,
        input_schema: None,
        output_schema: None,
        annotations: None,
        execution: None,
    };
    assert!(build_calendar_search_request(&[invalid_tool]).is_err());
}

/// ts: declared upstream output is enforced separately from executor correlation and drift hashes
#[test]
fn declared_upstream_output_is_enforced_separately_from_executor_correlation_and_drift_hashes() {
    let read = list_calendars_read("actual-account");
    let mut schemas = synthetic_calendar_schemas();
    jset(
        &mut schemas,
        &["data", "tool_schemas", "GOOGLECALENDAR_LIST_CALENDARS", "output_schema", "properties", "items"],
        json!({ "type": "string" }),
    );
    let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap();
    assert!(verified.response(&read, &synthetic_calendar_executor(&read, json!({ "items": [] }), None)).is_err());
    verified
        .response(&read, &synthetic_calendar_executor(&read, json!({ "items": "declared representation" }), None))
        .unwrap();
    let mut mismatched = synthetic_calendar_executor(&read, json!({ "items": "declared representation" }), None);
    jget_mut(&mut mismatched, &["data", "results"]).as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("index", json!(1));
    assert!(verified.response(&read, &mismatched).is_err());
}

/// ts: Calendar output type failures report closed expected/actual types at known fields and collapsed array positions
#[test]
fn calendar_output_type_failures_report_closed_expected_actual_types_at_known_fields_and_collapsed_array_positions() {
    let cases = [
        (
            0usize,
            list_calendars_read("account"),
            json!({ "items": { "type": "array", "items": { "type": "object", "properties": { "id": { "type": "string" } } } } }),
            json!({ "items": [{ "id": null }] }),
            vec!["string"],
            "null",
            vec!["items", "array_index", "id"],
            false,
        ),
        (
            1usize,
            list_events_read("account", "calendar", "2026-11-04T15:00:00Z", "2026-11-04T16:00:00Z"),
            json!({ "data": { "type": "object", "properties": { "items": { "type": "array", "items": { "type": "object", "properties": { "start": { "type": "object", "properties": { "dateTime": { "type": "string" } } } } } } } } }),
            json!({ "data": { "items": [{ "start": { "dateTime": 918273645 } }] } }),
            vec!["string"],
            "number",
            vec!["data", "items", "array_index", "start", "dateTime"],
            false,
        ),
        (
            2usize,
            get_event_read("account", "calendar", "event"),
            json!({ "error": { "type": ["string", "null"] } }),
            json!({ "error": { "private_secret": "private-value" } }),
            vec!["string", "null"],
            "object",
            vec!["error"],
            true,
        ),
    ];
    for (index, read, props, value, expected, actual, path, nullable_allowed) in cases {
        let mut schemas = synthetic_calendar_schemas();
        set_output_schema(&mut schemas, CALENDAR_SCHEMA_SLUGS[index], json!({ "type": "object", "properties": props }));
        let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap();
        let failure = verified.response(&read, &synthetic_calendar_executor(&read, value, None)).unwrap_err();
        assert_eq!(failure.stage, "read_response");
        assert_eq!(failure.reason, "invalid");
        let facts = failure.facts.as_ref().unwrap();
        let mismatch = facts.type_mismatch.as_ref().unwrap();
        assert_eq!(
            aiden_json::to_value(mismatch).unwrap(),
            json!({
                "expected": expected,
                "actual": actual,
                "path": path,
                "truncated": false,
                "declaration": {
                    "required": false,
                    "default": "missing",
                    "nullableAllowed": nullable_allowed
                }
            })
        );
        let serialized = jstr(facts);
        for secret in ["918273645", "private_secret", "private-value"] {
            assert!(!serialized.contains(secret));
        }
    }
}

/// ts: type diagnostics resolve escaped and dynamic names without exposing names, indexes, paths or values
#[test]
fn type_diagnostics_resolve_escaped_and_dynamic_names_without_exposing_names_indexes_paths_or_values() {
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut schemas,
        CALENDAR_SCHEMA_SLUGS[0],
        json!({
            "type": "object",
            "properties": {
                "data": {
                    "type": "object",
                    "properties": {
                        "private~/secret": {
                            "type": "object",
                            "properties": {
                                "314159": { "type": "integer" }
                            }
                        }
                    }
                }
            }
        }),
    );
    let read = list_calendars_read("private-account");
    let failure = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
        .unwrap()
        .response(
            &read,
            &synthetic_calendar_executor(&read, json!({ "data": { "private~/secret": { "314159": false } } }), None),
        )
        .unwrap_err();
    let facts = failure.facts.as_ref().unwrap();
    assert_eq!(
        aiden_json::to_value(facts.type_mismatch.as_ref().unwrap()).unwrap(),
        json!({
            "expected": ["integer"],
            "actual": "boolean",
            "path": ["data", "other", "other"],
            "truncated": false,
            "declaration": { "required": false, "default": "missing", "nullableAllowed": false }
        })
    );
    let serialized = jstr(facts);
    for secret in ["private~/secret", "private~0~1secret", "314159", "private-account", "instancePath", "schemaPath"] {
        assert!(!serialized.contains(secret));
    }
}

/// ts: type diagnostics canonicalize only bounded known ASCII aliases and describe direct field declarations
#[test]
fn type_diagnostics_canonicalize_only_bounded_known_ascii_aliases_and_describe_direct_field_declarations() {
    let cases: [(&str, &str, bool, Option<Value>, &str); 7] = [
        ("next_sync_token", "nextSyncToken", false, Some(Value::Null), "null"),
        ("NEXT_PAGE_TOKEN", "nextPageToken", true, Some(json!("private-default-value")), "other"),
        ("Time_Zone", "timeZone", false, None, "missing"),
        ("private_next_sync_token", "other", true, Some(Value::Null), "null"),
        (" next_sync_token", "other", false, None, "missing"),
        ("next_s\u{0443}nc_token", "other", false, None, "missing"),
        ("n_ext_sync_token", "other", false, None, "missing"),
    ];
    for (name, canonical, required, default_value, default_category) in cases {
        let mut schemas = synthetic_calendar_schemas();
        let mut field = Object::new();
        field.insert("type", Value::from("string"));
        if let Some(default_val) = default_value {
            field.insert("default", default_val);
        }
        let mut data_props = Object::new();
        data_props.insert(name, Value::Object(field));
        let mut data_schema = Object::new();
        data_schema.insert("type", Value::from("object"));
        data_schema.insert("properties", Value::Object(data_props));
        if required {
            data_schema.insert("required", json!([name]));
        }
        set_output_schema(
            &mut schemas,
            CALENDAR_SCHEMA_SLUGS[0],
            json!({ "type": "object", "properties": { "DATA": Value::Object(data_schema) } }),
        );
        let read = list_calendars_read("private-account");
        let mut data_val = Object::new();
        data_val.insert(name, Value::Null);
        let failure = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
            .unwrap()
            .response(&read, &synthetic_calendar_executor(&read, json!({ "DATA": Value::Object(data_val) }), None))
            .unwrap_err();
        let facts = failure.facts.as_ref().unwrap();
        let mismatch = facts.type_mismatch.as_ref().unwrap();
        assert_eq!(mismatch.path, vec!["data".to_owned(), canonical.to_owned()]);
        assert_eq!(
            aiden_json::to_value(mismatch.declaration.as_ref().unwrap()).unwrap(),
            json!({ "required": required, "default": default_category, "nullableAllowed": false })
        );
        let serialized = jstr(facts);
        for secret in [
            "private-default-value",
            "private_next_sync_token",
            "next_s\u{0443}nc_token",
            "n_ext_sync_token",
            "private-account",
        ] {
            assert!(!serialized.contains(secret));
        }
    }
}

/// ts: composed field constraints leave ambiguous required declarations unknown without weakening validation
#[test]
fn composed_field_constraints_leave_ambiguous_required_declarations_unknown_without_weakening_validation() {
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut schemas,
        CALENDAR_SCHEMA_SLUGS[0],
        json!({
            "type": "object",
            "properties": { "next_sync_token": { "type": "string", "default": null } },
            "allOf": [{ "required": ["next_sync_token"] }]
        }),
    );
    let read = list_calendars_read("account");
    let failure = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
        .unwrap()
        .response(&read, &synthetic_calendar_executor(&read, json!({ "next_sync_token": null }), None))
        .unwrap_err();
    assert_eq!(
        aiden_json::to_value(
            failure.facts.as_ref().unwrap().type_mismatch.as_ref().unwrap().declaration.as_ref().unwrap()
        )
        .unwrap(),
        json!({ "required": "unknown", "default": "null", "nullableAllowed": false })
    );
}

/// ts: parent and deeper ancestor composition prevent a local nullable declaration from claiming effective null acceptance
#[test]
fn parent_and_deeper_ancestor_composition_prevent_a_local_nullable_declaration_from_claiming_effective_null_acceptance()
{
    for nested in [false, true] {
        let mut schemas = synthetic_calendar_schemas();
        let local = json!({ "type": "object", "properties": { "items": { "type": ["string", "null"] } } });
        let restriction = json!({ "properties": { "items": { "enum": [true, "valid"] } } });
        let output = if nested {
            json!({ "type": "object", "properties": { "data": local }, "allOf": [{ "properties": { "data": restriction } }] })
        } else {
            json!({ "type": "object", "properties": { "items": { "type": ["string", "null"] } }, "allOf": [restriction] })
        };
        set_output_schema(&mut schemas, CALENDAR_SCHEMA_SLUGS[0], output);
        let read = list_calendars_read("account");
        let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap();
        let response = |items: Value| {
            synthetic_calendar_executor(
                &read,
                if nested { json!({ "data": { "items": items } }) } else { json!({ "items": items }) },
                None,
            )
        };
        let type_failure = verified.response(&read, &response(json!(true))).unwrap_err();
        let null_failure = verified.response(&read, &response(Value::Null)).unwrap_err();
        assert_eq!(type_failure.facts.as_ref().unwrap().keyword, "type");
        assert_eq!(
            aiden_json::to_value(
                type_failure.facts.as_ref().unwrap().type_mismatch.as_ref().unwrap().declaration.as_ref().unwrap()
            )
            .unwrap(),
            json!({ "required": "unknown", "default": "missing", "nullableAllowed": "unknown" })
        );
        assert_eq!(null_failure.stage, "read_response");
        assert_eq!(null_failure.facts.as_ref().unwrap().keyword, "enum");
        verified.response(&read, &response(json!("valid"))).unwrap();
    }
}

/// ts: declarations inside alternative schema branches never claim global nullability
#[test]
fn declarations_inside_alternative_schema_branches_never_claim_global_nullability() {
    for keyword in ["anyOf", "oneOf"] {
        let mut schemas = synthetic_calendar_schemas();
        let mut data_schema = Object::new();
        data_schema.insert("type", Value::from("object"));
        data_schema.insert(
            keyword,
            json!([
                { "type": "object", "properties": { "items": { "type": "string" } } },
                { "type": "object", "properties": { "items": { "type": "null" } } }
            ]),
        );
        set_output_schema(
            &mut schemas,
            CALENDAR_SCHEMA_SLUGS[0],
            json!({ "type": "object", "properties": { "data": Value::Object(data_schema) } }),
        );
        let read = list_calendars_read("account");
        let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap();
        let failure = verified
            .response(&read, &synthetic_calendar_executor(&read, json!({ "data": { "items": true } }), None))
            .unwrap_err();
        assert_eq!(failure.facts.as_ref().unwrap().keyword, "type");
        assert!(failure.facts.as_ref().unwrap().type_mismatch.as_ref().unwrap().declaration.is_none());
        verified
            .response(&read, &synthetic_calendar_executor(&read, json!({ "data": { "items": null } }), None))
            .unwrap();
    }
}

/// ts: declared optional inert null string metadata validates without changing the original Calendar response
#[test]
fn declared_optional_inert_null_string_metadata_validates_without_changing_the_original_calendar_response() {
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut schemas,
        CALENDAR_SCHEMA_SLUGS[0],
        json!({
            "type": "object",
            "properties": {
                "successful": { "type": "boolean" },
                "error": { "type": "null" },
                "data": {
                    "type": "object",
                    "properties": {
                        "items": { "type": "array", "items": { "type": "object" } },
                        "aux_note": { "type": "string" }
                    },
                    "required": ["items"],
                    "additionalProperties": false
                }
            },
            "required": ["successful", "data"],
            "additionalProperties": false
        }),
    );
    let read = list_calendars_read("explicit-account");
    let response = json!({
        "successful": true,
        "error": null,
        "data": { "items": [{ "id": "explicit-calendar", "accessRole": "reader", "summary": "Calendar" }], "aux_note": null }
    });
    let reply = synthetic_calendar_executor(&read, response.clone(), None);
    let before = reply.clone();
    verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap().response(&read, &reply).unwrap();
    assert_eq!(reply, before);
    assert_eq!(jget(&response, &["data", "aux_note"]), &Value::Null);
    assert_eq!(jget(&reply, &["data", "results"]).as_array().unwrap().len(), 1);
}

/// ts: direct declared page-record null metadata validates only for the known list collections
#[test]
fn direct_declared_page_record_null_metadata_validates_only_for_the_known_list_collections() {
    for (kind, collection) in [("listCalendars", "items"), ("listCalendars", "calendars"), ("listEvents", "items")] {
        for wrapped in [false, true] {
            let mut schemas = synthetic_calendar_schemas();
            let slug = if kind == "listCalendars" { CALENDAR_SCHEMA_SLUGS[0] } else { CALENDAR_SCHEMA_SLUGS[1] };
            let mut page_props = Object::new();
            page_props.insert(
                collection,
                json!({
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 2,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "aux_note": { "type": "string" },
                            "aux_hint": { "type": "string", "default": null }
                        },
                        "required": ["id"]
                    }
                }),
            );
            let page = json!({ "type": "object", "properties": Value::Object(page_props) });
            set_output_schema(
                &mut schemas,
                slug,
                if wrapped {
                    json!({ "type": "object", "properties": { "successful": { "type": "boolean" }, "data": page } })
                } else {
                    page
                },
            );
            let read = if kind == "listCalendars" {
                list_calendars_read("account")
            } else {
                list_events_read("account", "calendar", "2026-11-03T15:00:00Z", "2026-11-03T16:00:00Z")
            };
            let mut payload = Object::new();
            payload.insert(
                collection,
                json!([
                    { "id": "first", "aux_note": null, "aux_hint": null },
                    { "id": "second", "aux_note": null, "aux_hint": null }
                ]),
            );
            let response = if wrapped {
                json!({ "successful": true, "data": Value::Object(payload) })
            } else {
                Value::Object(payload)
            };
            let reply = synthetic_calendar_executor(&read, response, None);
            let before = reply.clone();
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &reply)
                .unwrap();
            assert_eq!(reply, before);
        }
    }
}

/// ts: page-record omission preserves protected fields and declared required/default/type boundaries
#[test]
fn page_record_omission_preserves_protected_fields_and_declared_required_default_type_boundaries() {
    let read = list_events_read("account", "calendar", "2026-11-03T15:00:00Z", "2026-11-03T16:00:00Z");
    for key in [
        "id",
        "status",
        "summary",
        "location",
        "start",
        "end",
        "dateTime",
        "recurringEventId",
        "originalStartTime",
        "nextPageToken",
        "error",
        "PerMISSIONS_note",
        "vendorGrAntsHint",
    ] {
        let mut schemas = synthetic_calendar_schemas();
        let mut props = Object::new();
        props.insert(key, json!({ "type": "string" }));
        set_output_schema(
            &mut schemas,
            CALENDAR_SCHEMA_SLUGS[1],
            json!({ "type": "object", "properties": { "items": { "type": "array", "items": { "type": "object", "properties": Value::Object(props) } } } }),
        );
        let mut item = Object::new();
        item.insert(key, Value::Null);
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, json!({ "items": [Value::Object(item)] }), None))
                .is_err()
        );
    }
    let cases = [
        (json!({ "type": "string" }), json!({ "aux_note": null }), json!({ "required": ["aux_note"] })),
        (json!({ "type": "string", "default": "private-default-event" }), json!({ "aux_note": null }), json!({})),
        (json!({ "type": "string", "enum": ["ready"] }), json!({ "aux_note": null }), json!({})),
        (json!({ "type": "string", "const": "ready" }), json!({ "aux_note": null }), json!({})),
        (json!({ "type": ["string"] }), json!({ "aux_note": null }), json!({})),
        (json!({ "type": "object" }), json!({ "aux_note": null }), json!({})),
        (json!({ "type": "string" }), json!({ "aux_note": 7 }), json!({})),
        (
            json!({ "type": "string" }),
            json!({ "aux_note": null, "undeclared": null }),
            json!({ "additionalProperties": false }),
        ),
        (json!({ "type": "string" }), json!({ "aux_note": null }), json!({ "allOf": [{ "type": "object" }] })),
        (json!({ "type": "string" }), json!({ "aux_note": null }), json!({ "maxProperties": 1 })),
        (
            json!({ "type": "string" }),
            json!({ "aux_note": null }),
            json!({ "default": { "id": "private-default-event" } }),
        ),
    ];
    for (field, entry, extra) in cases {
        let mut schemas = synthetic_calendar_schemas();
        let mut item_schema = Object::new();
        item_schema.insert("type", Value::from("object"));
        item_schema.insert("properties", json!({ "aux_note": field }));
        for (k, v) in extra.as_object().unwrap() {
            item_schema.insert(k.clone(), v.clone());
        }
        set_output_schema(
            &mut schemas,
            CALENDAR_SCHEMA_SLUGS[1],
            json!({ "type": "object", "properties": { "items": { "type": "array", "items": Value::Object(item_schema) } } }),
        );
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, json!({ "items": [entry] }), None))
                .is_err()
        );
    }
}

/// ts: record metadata compatibility cannot erase array constraints, nested values or operation boundaries
#[test]
fn record_metadata_compatibility_cannot_erase_array_constraints_nested_values_or_operation_boundaries() {
    let read = list_events_read("account", "calendar", "2026-11-03T15:00:00Z", "2026-11-03T16:00:00Z");
    let item = json!({ "type": "object", "properties": { "aux_note": { "type": "string" } } });
    let cases = [
        (json!({ "type": "array", "items": item, "minItems": 2 }), json!([{ "aux_note": null }])),
        (json!({ "type": "array", "items": item, "maxItems": 0 }), json!([{ "aux_note": null }])),
        (
            json!({ "type": "array", "items": item, "uniqueItems": true }),
            json!([{ "aux_note": null }, { "aux_note": null }]),
        ),
        (json!({ "type": "array", "items": item, "enum": [[{}]] }), json!([{ "aux_note": null }])),
        (json!({ "type": "array", "items": item, "const": [{}] }), json!([{ "aux_note": null }])),
        (json!({ "type": "array", "items": item, "allOf": [{ "type": "array" }] }), json!([{ "aux_note": null }])),
        (
            json!({ "type": "array", "items": item, "default": [{ "id": "private-default-event" }] }),
            json!([{ "aux_note": null }]),
        ),
        (json!({ "type": ["array"], "items": item }), json!([{ "aux_note": null }])),
        (
            json!({ "type": "array", "items": { "type": ["object"], "properties": { "aux_note": { "type": "string" } } } }),
            json!([{ "aux_note": null }]),
        ),
        (json!({ "type": "array", "items": item }), json!([null])),
        (
            json!({ "type": "array", "items": { "type": "object", "properties": { "start": item } } }),
            json!([{ "start": { "aux_note": null } }]),
        ),
        (
            json!({ "type": "array", "items": { "type": "object", "properties": { "attendees": { "type": "array", "items": item } } } }),
            json!([{ "attendees": [{ "aux_note": null }] }]),
        ),
    ];
    for (array_schema, entries) in cases {
        let mut schemas = synthetic_calendar_schemas();
        set_output_schema(
            &mut schemas,
            CALENDAR_SCHEMA_SLUGS[1],
            json!({ "type": "object", "properties": { "items": array_schema } }),
        );
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, json!({ "items": entries }), None))
                .is_err()
        );
    }
    let get = get_event_read("account", "calendar", "event");
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut schemas,
        CALENDAR_SCHEMA_SLUGS[2],
        json!({ "type": "object", "properties": { "items": { "type": "array", "items": item } } }),
    );
    assert!(
        verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
            .unwrap()
            .response(&get, &synthetic_calendar_executor(&get, json!({ "items": [{ "aux_note": null }] }), None))
            .is_err()
    );
    let mut unknown = synthetic_calendar_schemas();
    set_output_schema(
        &mut unknown,
        CALENDAR_SCHEMA_SLUGS[1],
        json!({ "type": "object", "properties": {}, "additionalProperties": { "type": "array", "items": item } }),
    );
    assert!(
        verify_calendar_contract(&synthetic_calendar_metadata(), &unknown, None)
            .unwrap()
            .response(&read, &synthetic_calendar_executor(&read, json!({ "items": [{ "aux_note": null }] }), None))
            .is_err()
    );
}

/// ts: record compatibility refusal retains only closed item-schema eligibility facts
#[test]
fn record_compatibility_refusal_retains_only_closed_item_schema_eligibility_facts() {
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut schemas,
        CALENDAR_SCHEMA_SLUGS[1],
        json!({
            "type": "object",
            "properties": {
                "items": {
                    "type": "array",
                    "default": [{ "id": "private-default-event" }],
                    "items": {
                        "type": ["object"],
                        "properties": { "aux_note": { "type": "string" } },
                        "default": { "id": "private-record-default" }
                    }
                }
            }
        }),
    );
    let read = list_events_read("account", "calendar", "2026-11-03T15:00:00Z", "2026-11-03T16:00:00Z");
    let failure = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
        .unwrap()
        .response(&read, &synthetic_calendar_executor(&read, json!({ "items": [{ "aux_note": null }] }), None))
        .unwrap_err();
    let facts = failure.facts.as_ref().unwrap();
    let locs = facts.page_shape.as_ref().unwrap().locations.as_ref().unwrap();
    let item_schema = jget(locs, &["root", "collections", "items", "itemSchema"]);
    assert_eq!(
        *item_schema,
        json!({
            "context": "non_object",
            "objectType": "singleton_array",
            "arrayComposition": false,
            "arrayValueConstraint": false,
            "arrayDefault": "other",
            "recordDefault": "other"
        })
    );
    let serialized = jstr(facts);
    for secret in ["private-default-event", "private-record-default", "aux_note"] {
        assert!(!serialized.contains(secret));
    }
}

/// ts: uniqueness-constrained record arrays remain untouched by null omission
#[test]
fn uniqueness_constrained_record_arrays_remain_untouched_by_null_omission() {
    let schema = json!({
        "type": "object",
        "properties": {
            "items": {
                "type": "array",
                "uniqueItems": true,
                "items": {
                    "type": "object",
                    "properties": { "id": { "type": "string" }, "aux_note": { "type": "string" } }
                }
            }
        }
    });
    let original = json!({ "items": [{ "id": "one", "aux_note": null }, { "id": "two", "aux_note": null }] });
    let copy = calendar_output_validation_copy(&schema, &original, Some("listEvents")).unwrap();
    assert_eq!(copy, original);
}

/// ts: optional null page cursors validate only in known list page contexts without changing the reply
#[test]
fn optional_null_page_cursors_validate_only_in_known_list_page_contexts_without_changing_the_reply() {
    for kind in ["listCalendars", "listEvents"] {
        for wrapped in [false, true] {
            for key in ["nextPageToken", "next_page_token"] {
                let read = if kind == "listCalendars" {
                    list_calendars_read("account")
                } else {
                    list_events_read("account", "calendar", "2026-11-03T15:00:00Z", "2026-11-03T16:00:00Z")
                };
                let mut page_props = Object::new();
                page_props.insert("items", json!({ "type": "array", "items": { "type": "object" } }));
                page_props.insert(key, json!({ "type": "string" }));
                let page_schema = json!({ "type": "object", "properties": Value::Object(page_props) });
                let mut schemas = synthetic_calendar_schemas();
                let slug = if kind == "listCalendars" { CALENDAR_SCHEMA_SLUGS[0] } else { CALENDAR_SCHEMA_SLUGS[1] };
                set_output_schema(
                    &mut schemas,
                    slug,
                    if wrapped {
                        json!({ "type": "object", "properties": { "successful": { "type": "boolean" }, "data": page_schema } })
                    } else {
                        page_schema
                    },
                );
                let mut page = Object::new();
                page.insert("items", json!([]));
                page.insert(key, Value::Null);
                let page_val = Value::Object(page);
                let reply = synthetic_calendar_executor(
                    &read,
                    if wrapped { json!({ "successful": true, "data": page_val.clone() }) } else { page_val.clone() },
                    None,
                );
                let before = reply.clone();
                verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                    .unwrap()
                    .response(&read, &reply)
                    .unwrap();
                assert_eq!(reply, before);
                assert_eq!(jget(&page_val, &[key]), &Value::Null);
            }
        }
    }
}

/// ts: null page-end compatibility never supplies defaults or weakens cursor declarations and context
#[test]
fn null_page_end_compatibility_never_supplies_defaults_or_weakens_cursor_declarations_and_context() {
    let read = list_calendars_read("account");
    let cases = [
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string" } }, "required": ["nextPageToken"] }),
            json!({ "items": [], "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" } }, "additionalProperties": false }),
            json!({ "items": [], "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string", "default": "default-account-page" } } }),
            json!({ "items": [], "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string", "enum": ["one"] } } }),
            json!({ "items": [], "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string", "const": "one" } } }),
            json!({ "items": [], "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string" } }, "allOf": [{ "type": "object" }] }),
            json!({ "items": [], "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "data": { "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string" } }, "anyOf": [{ "type": "object" }] } } }),
            json!({ "successful": true, "data": { "items": [], "nextPageToken": null } }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": ["string"] } } }),
            json!({ "items": [], "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "nextPageToken": { "type": "string" } } }),
            json!({ "nextPageToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string" } } }),
            json!({ "items": [], "nextPageToken": 7 }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string" } } }),
            json!({ "items": [], "nextPageToken": false }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextSyncToken": { "type": "string" } } }),
            json!({ "items": [], "nextSyncToken": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "next_sync_token": { "type": "string" } } }),
            json!({ "items": [], "next_sync_token": null }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array" }, "NextPageToken": { "type": "string" } } }),
            json!({ "items": [], "NextPageToken": null }),
        ),
    ];
    for (schema, response) in cases {
        let mut schemas = synthetic_calendar_schemas();
        set_output_schema(&mut schemas, CALENDAR_SCHEMA_SLUGS[0], schema);
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, response, None))
                .is_err()
        );
    }
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut schemas,
        CALENDAR_SCHEMA_SLUGS[2],
        json!({ "type": "object", "properties": { "items": { "type": "array" }, "nextPageToken": { "type": "string" } } }),
    );
    let get = get_event_read("account", "calendar", "event");
    assert!(
        verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
            .unwrap()
            .response(&get, &synthetic_calendar_executor(&get, json!({ "items": [], "nextPageToken": null }), None))
            .is_err()
    );
}

/// ts: rejected list output exposes only fixed collection, first-record and null-cursor policy shape
#[test]
fn rejected_list_output_exposes_only_fixed_collection_first_record_and_null_cursor_policy_shape() {
    for collection in ["items", "calendars", "calendarList", "calendar_list"] {
        for legacy in [false, true] {
            let mut schemas = synthetic_calendar_schemas();
            let singleton = collection == "items";
            let mut data_props = Object::new();
            data_props.insert(collection, json!({ "type": "array", "items": { "type": "object" } }));
            data_props.insert(
                "nextPageToken",
                if singleton { json!({ "type": ["string"] }) } else { json!({ "type": "string" }) },
            );
            data_props.insert("status", json!({ "type": "string" }));
            set_output_schema(
                &mut schemas,
                CALENDAR_SCHEMA_SLUGS[0],
                json!({
                    "type": "object",
                    "properties": {
                        "successful": { "type": "boolean" },
                        "successfull": { "type": "boolean" },
                        "data": { "type": "object", "properties": Value::Object(data_props) }
                    }
                }),
            );
            let first = json!({
                "id": "private-id", "accessRole": "reader", "access_role": "owner", "summary": "private-summary",
                "name": "private-name", "calendar_id": "private-calendar", "calendarId": "private-calendar",
                "private_unknown": "private-value"
            });
            let mut data_val = Object::new();
            data_val.insert(collection, json!([first]));
            data_val.insert("nextPageToken", Value::Null);
            data_val.insert("status", Value::Null);
            let mut resp_val = Object::new();
            resp_val.insert(if legacy { "successfull" } else { "successful" }, Value::Bool(true));
            resp_val.insert("error", Value::Null);
            resp_val.insert("data", Value::Object(data_val));
            let read = list_calendars_read("private-account");
            let failure = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, Value::Object(resp_val), None))
                .unwrap_err();
            assert_eq!(failure.stage, "read_response");
            let facts = failure.facts.as_ref().unwrap();
            let shape = facts.page_shape.as_ref().unwrap();
            assert!(shape.bounded);
            let locs = shape.locations.as_ref().unwrap();
            let root = jget(locs, &["root"]);
            let data = jget(locs, &["data"]);
            assert_eq!(
                jget(root, &["successful"]),
                &json!({ "type": if legacy { "missing" } else { "boolean" }, "outcome": if legacy { "missing" } else { "true" } })
            );
            assert_eq!(
                jget(root, &["successfull"]),
                &json!({ "type": if legacy { "boolean" } else { "missing" }, "outcome": if legacy { "true" } else { "missing" } })
            );
            assert_eq!(jget(root, &["error"]), &json!("null"));
            assert_eq!(jget(root, &["data"]), &json!("object"));
            assert_eq!(jget(data, &["itemsArray"]), &json!(singleton));
            assert_eq!(
                jget(data, &["schema"]),
                &json!({ "context": "simple", "objectType": "exact", "ancestorRestricted": false })
            );
            assert_eq!(
                jget(data, &["cursors", "nextPageToken"]),
                &json!({
                    "value": "null",
                    "declaredType": if singleton { "singleton_array" } else { "exact" },
                    "required": false,
                    "default": "missing",
                    "plainString": !singleton
                })
            );
            let selected = jget(data, &["collections", collection]);
            assert_eq!(jget(selected, &["value"]), &json!("array"));
            assert_eq!(jget(selected, &["declaredArray"]), &json!(true));
            assert_eq!(jget(selected, &["count"]), &json!(1));
            assert_eq!(
                jget(selected, &["first"]),
                &json!({
                    "value": "object",
                    "fields": {
                        "id": "string", "accessRole": "string", "access_role": "string", "summary": "string",
                        "name": "string", "calendar_id": "string", "calendarId": "string",
                        "status": "missing", "start": "missing", "end": "missing",
                        "recurringEventId": "missing", "originalStartTime": "missing"
                    }
                })
            );
            let serialized = jstr(facts);
            for secret in [
                "private-id",
                "private-summary",
                "private-name",
                "private-calendar",
                "private-account",
                "private_unknown",
                "private-value",
                "reader",
                "owner",
            ] {
                assert!(!serialized.contains(secret));
            }
            assert!(serialized.len() < 16 * 1024);
        }
    }
}

/// ts: calendars representation requires a current explicit array declaration and never extends other operations
#[test]
fn calendars_representation_requires_a_current_explicit_array_declaration_and_never_extends_other_operations() {
    let read = list_calendars_read("account");
    for schema in [
        json!({ "type": "object", "properties": {}, "additionalProperties": true }),
        json!({ "type": "object", "properties": { "calendars": { "type": ["array"] } } }),
        json!({ "type": "object", "properties": { "calendars": { "type": "object" } } }),
        json!({ "type": "object", "properties": { "calendars": { "type": "array" } }, "allOf": [{ "type": "object" }] }),
    ] {
        let mut schemas = synthetic_calendar_schemas();
        set_output_schema(&mut schemas, CALENDAR_SCHEMA_SLUGS[0], schema);
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, json!({ "calendars": [] }), None))
                .is_err()
        );
    }
    for (operation, slug) in [
        (
            list_events_read("account", "calendar", "2026-11-03T15:00:00Z", "2026-11-03T16:00:00Z"),
            CALENDAR_SCHEMA_SLUGS[1],
        ),
        (get_event_read("account", "calendar", "event"), CALENDAR_SCHEMA_SLUGS[2]),
    ] {
        let mut schemas = synthetic_calendar_schemas();
        set_output_schema(
            &mut schemas,
            slug,
            json!({ "type": "object", "properties": { "calendars": { "type": "array" } } }),
        );
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&operation, &synthetic_calendar_executor(&operation, json!({ "calendars": [] }), None))
                .is_err()
        );
    }
    let mut schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut schemas,
        CALENDAR_SCHEMA_SLUGS[1],
        json!({ "type": "object", "properties": { "events": { "type": "array", "items": { "type": "object" } } } }),
    );
    let events = list_events_read("account", "calendar", "2026-11-03T15:00:00Z", "2026-11-03T16:00:00Z");
    let failure = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
        .unwrap()
        .response(
            &events,
            &synthetic_calendar_executor(
                &events,
                json!({ "events": [{ "id": "private-event", "status": "confirmed", "start": {}, "end": {}, "recurringEventId": "private-series", "originalStartTime": {} }] }),
                None,
            ),
        )
        .unwrap_err();
    let facts = failure.facts.as_ref().unwrap();
    let locs = facts.page_shape.as_ref().unwrap().locations.as_ref().unwrap();
    let collection = jget(locs, &["root", "collections", "events"]);
    assert_eq!(jget(collection, &["declaredArray"]), &json!(true));
    assert_eq!(jget(collection, &["count"]), &json!(1));
    assert_eq!(jget(collection, &["first", "fields", "status"]), &json!("string"));
    assert_eq!(jget(collection, &["first", "fields", "start"]), &json!("object"));
    assert_eq!(jget(collection, &["first", "fields", "end"]), &json!("object"));
    assert_eq!(jget(collection, &["first", "fields", "recurringEventId"]), &json!("string"));
    assert_eq!(jget(collection, &["first", "fields", "originalStartTime"]), &json!("object"));
    let serialized = jstr(facts);
    for secret in ["private-event", "private-series", "confirmed"] {
        assert!(!serialized.contains(secret));
    }
}

/// ts: page shape projections cap counts and classify schema context without unknown names or accessor execution
#[test]
fn page_shape_projections_cap_counts_and_classify_schema_context_without_unknown_names_or_accessor_execution() {
    let schema = json!({
        "type": "object",
        "minProperties": 1,
        "properties": {
            "data": {
                "type": ["object"],
                "properties": {
                    "items": { "type": "array" },
                    "nextPageToken": { "type": "string", "default": "private-default" }
                }
            }
        }
    });
    let items: Vec<Value> = (0..600).map(|_| json!({ "id": "private-identity" })).collect();
    let shape = composio_calendar_page_shape_facts(
        &schema,
        &json!({ "successful": false, "data": { "items": items, "nextPageToken": null } }),
    );
    let locs = shape.locations.as_ref().unwrap();
    assert_eq!(jget(locs, &["root", "schema", "context"]), &json!("property_count"));
    assert_eq!(jget(locs, &["data", "schema", "objectType"]), &json!("singleton_array"));
    assert_eq!(jget(locs, &["data", "schema", "ancestorRestricted"]), &json!(true));
    assert_eq!(jget(locs, &["data", "collections", "items", "count"]), &json!(501));
    assert_eq!(jget(locs, &["data", "collections", "items", "declaredArray"]), &json!("unknown"));
    assert_eq!(jget(locs, &["data", "cursors", "nextPageToken", "default"]), &json!("other"));
    assert_eq!(jget(locs, &["data", "cursors", "nextPageToken", "plainString"]), &json!("unknown"));
    let composed = composio_calendar_page_shape_facts(
        &json!({ "type": "object", "properties": {}, "allOf": [{ "type": "object" }] }),
        &json!({ "response": { "data": { "calendar_list": [] } } }),
    );
    let clocs = composed.locations.as_ref().unwrap();
    assert_eq!(jget(clocs, &["root", "schema", "context"]), &json!("composition"));
    assert_eq!(jget(clocs, &["response_data", "collections", "calendar_list", "count"]), &json!(0));
    let serialized = jstr(&shape);
    for secret in ["private-default", "private-identity", "600"] {
        assert!(!serialized.contains(secret));
    }
    let oversized = json!({ "calendars": "x".repeat(300 * 1024) });
    let bounded_fail = composio_calendar_page_shape_facts(&json!({ "type": "object", "properties": {} }), &oversized);
    assert!(!bounded_fail.bounded);
    assert!(bounded_fail.locations.is_none());
}

/// ts: inert null compatibility never removes authority, cursor, error or partial metadata
#[test]
fn inert_null_compatibility_never_removes_authority_cursor_error_or_partial_metadata() {
    for key in [
        "id",
        "connected_account_id",
        "accessRole",
        "status",
        "summary",
        "location",
        "start",
        "end",
        "dateTime",
        "recurringEventId",
        "originalStartTime",
        "error",
        "successful",
        "items",
        "response",
        "total_count",
        "nextPageToken",
        "next_sync_token",
        "nextCursor",
        "has_more",
        "truncated",
        "remote_file_info",
    ] {
        let mut schemas = synthetic_calendar_schemas();
        let mut props = Object::new();
        props.insert(key, json!({ "type": "string" }));
        set_output_schema(
            &mut schemas,
            CALENDAR_SCHEMA_SLUGS[0],
            json!({ "type": "object", "properties": Value::Object(props) }),
        );
        let read = list_calendars_read("account");
        let mut val = Object::new();
        val.insert(key, Value::Null);
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, Value::Object(val), None))
                .is_err()
        );
    }
}

/// ts: plural semantic and correlation metadata remains subject to the original string validator
#[test]
fn plural_semantic_and_correlation_metadata_remains_subject_to_the_original_string_validator() {
    for nested in [false, true] {
        for key in [
            "permissions",
            "credentials",
            "grants",
            "scopes",
            "correlation",
            "correlations",
            "correlation_key",
            "correlationkeys",
            "requestCorrelation",
            "errors",
            "counts",
            "accounts",
            "calendars",
            "events",
            "cursors",
            "tokens",
            "pages",
            "continuations",
            "timestamps",
            "dates",
            "times",
            "roles",
            "statuses",
            "summaries",
            "locations",
            "recurrences",
            "defaults",
            "responses",
            "results",
            "signatures",
        ] {
            let mut props = Object::new();
            props.insert(key, json!({ "type": "string" }));
            let field = json!({ "type": "object", "properties": Value::Object(props) });
            let mut schemas = synthetic_calendar_schemas();
            set_output_schema(
                &mut schemas,
                CALENDAR_SCHEMA_SLUGS[0],
                if nested { json!({ "type": "object", "properties": { "data": field } }) } else { field },
            );
            let read = list_calendars_read("account");
            let mut inner = Object::new();
            inner.insert(key, Value::Null);
            let value = if nested { json!({ "data": Value::Object(inner) }) } else { Value::Object(inner) };
            let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap();
            let err = verified.response(&read, &synthetic_calendar_executor(&read, value, None)).unwrap_err();
            assert_eq!(err.stage, "read_response");
        }
    }
}

/// ts: case and underscore variants cannot disguise protected plural metadata
#[test]
fn case_and_underscore_variants_cannot_disguise_protected_plural_metadata() {
    for nested in [false, true] {
        for key in ["GrAnts", "PerMISSIONS", "CreDentials", "sCOpes", "ErRors", "CoUnts", "Gra_nts", "Cor_reLATIONS"] {
            let mut props = Object::new();
            props.insert(key, json!({ "type": "string" }));
            let field = json!({ "type": "object", "properties": Value::Object(props) });
            let mut schemas = synthetic_calendar_schemas();
            set_output_schema(
                &mut schemas,
                CALENDAR_SCHEMA_SLUGS[0],
                if nested { json!({ "type": "object", "properties": { "data": field } }) } else { field },
            );
            let read = list_calendars_read("account");
            let mut inner = Object::new();
            inner.insert(key, Value::Null);
            let response = if nested { json!({ "data": Value::Object(inner) }) } else { Value::Object(inner) };
            let err = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, response, None))
                .unwrap_err();
            assert_eq!(err.stage, "read_response");
        }
    }
}

/// ts: irregular compound names cannot conceal a literal protected term
#[test]
fn irregular_compound_names_cannot_conceal_a_literal_protected_term() {
    for nested in [false, true] {
        for key in [
            "PerMISSIONS_note",
            "GrAnts_hint",
            "CreDentials_state",
            "CoUnt_text",
            "vendorGrAntsHint",
            "vendorPerMISSIONSNote",
            "vendorCreDentialsState",
            "vendorCoUntText",
            "hintPerMIS_SIONSSuffix",
            "vendor_note",
        ] {
            let mut props = Object::new();
            props.insert(key, json!({ "type": "string" }));
            let field = json!({ "type": "object", "properties": Value::Object(props) });
            let mut schemas = synthetic_calendar_schemas();
            set_output_schema(
                &mut schemas,
                CALENDAR_SCHEMA_SLUGS[0],
                if nested { json!({ "type": "object", "properties": { "data": field } }) } else { field },
            );
            let read = list_calendars_read("account");
            let mut inner = Object::new();
            inner.insert(key, Value::Null);
            let response = if nested { json!({ "data": Value::Object(inner) }) } else { Value::Object(inner) };
            let err = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, response, None))
                .unwrap_err();
            assert_eq!(err.stage, "read_response");
        }
    }
}

/// ts: inert null output handling refuses required, undeclared, composed, constrained and non-null invalid data
#[test]
fn inert_null_output_handling_refuses_required_undeclared_composed_constrained_and_non_null_invalid_data() {
    let read = list_calendars_read("account");
    let cases = [
        (
            json!({ "type": "object", "properties": { "aux_note": { "type": "string" } }, "required": ["aux_note"] }),
            json!({ "aux_note": null }),
        ),
        (json!({ "type": "object", "properties": {}, "additionalProperties": false }), json!({ "aux_note": null })),
        (json!({ "type": "object", "properties": { "aux_note": { "type": "string" } } }), json!({ "aux_note": 7 })),
        (json!({ "type": "object", "properties": { "aux_note": { "type": "object" } } }), json!({ "aux_note": null })),
        (
            json!({ "type": "object", "properties": { "aux_note": { "type": "string", "default": "private-default-data" } } }),
            json!({ "aux_note": null }),
        ),
        (
            json!({ "type": "object", "properties": { "aux_note": { "type": "string", "enum": ["ready"] } } }),
            json!({ "aux_note": null }),
        ),
        (
            json!({ "type": "object", "properties": { "aux_note": { "type": "string" } }, "allOf": [{ "type": "object" }] }),
            json!({ "aux_note": null }),
        ),
        (
            json!({ "type": "object", "properties": { "aux_note": { "type": "string" } }, "maxProperties": 1 }),
            json!({ "aux_note": null }),
        ),
        (
            json!({ "type": "object", "properties": { "data": { "type": "object", "properties": { "aux_note": { "type": "string" } }, "anyOf": [{ "type": "object" }] } } }),
            json!({ "data": { "aux_note": null } }),
        ),
        (
            json!({ "type": "object", "properties": { "items": { "type": "array", "items": { "type": "string" } } } }),
            json!({ "items": [null] }),
        ),
        (
            json!({ "type": "object", "properties": { "container": { "type": "object", "properties": { "aux_note": { "type": "string" } } } } }),
            json!({ "container": { "aux_note": null } }),
        ),
    ];
    for (schema, response) in cases {
        let mut schemas = synthetic_calendar_schemas();
        set_output_schema(&mut schemas, CALENDAR_SCHEMA_SLUGS[0], schema);
        assert!(
            verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None)
                .unwrap()
                .response(&read, &synthetic_calendar_executor(&read, response, None))
                .is_err()
        );
    }
    let mut unsafe_schemas = synthetic_calendar_schemas();
    set_output_schema(
        &mut unsafe_schemas,
        CALENDAR_SCHEMA_SLUGS[0],
        json!({ "type": "object", "properties": { "aux_note": { "type": "string", "pattern": "(a+)+$" } } }),
    );
    assert!(verify_calendar_contract(&synthetic_calendar_metadata(), &unsafe_schemas, None).is_err());
}

/// ts: the bounded validation copy preserves undeclared fields, arrays, originals and accessor refusal
#[test]
fn the_bounded_validation_copy_preserves_undeclared_fields_arrays_originals_and_accessor_refusal() {
    let schema = json!({
        "type": "object",
        "properties": {
            "aux_note": { "type": "string" },
            "data": { "type": "object", "properties": { "helper_note": { "type": "string", "default": null } } }
        }
    });
    let original = json!({
        "aux_note": null,
        "undeclared": null,
        "data": { "helper_note": null, "items": [{ "aux_note": null, "id": "private-calendar" }] }
    });
    let copy = calendar_output_validation_copy(&schema, &original, None).unwrap();
    assert!(!copy.as_object().unwrap().contains_key("aux_note"));
    assert!(!jget(&copy, &["data"]).as_object().unwrap().contains_key("helper_note"));
    assert!(copy.as_object().unwrap().contains_key("undeclared"));
    assert_eq!(jget(&copy, &["data", "items"]), jget(&original, &["data", "items"]));
    assert_eq!(jget(&original, &["aux_note"]), &Value::Null);
    assert_eq!(jget(&original, &["data", "helper_note"]), &Value::Null);
    assert!(calendar_output_validation_copy(&schema, &json!({ "aux_note": "x".repeat(256 * 1024) }), None).is_err());
}

/// ts: present executor output uses the restricted compiler before requests, including genuine failure representation
#[test]
fn present_executor_output_uses_the_restricted_compiler_before_requests_including_genuine_failure_representation() {
    for output in [
        Value::Null,
        json!({}),
        json!([]),
        json!({ "type": "object", "properties": { "data": { "type": "string", "pattern": "(a+)+$" } } }),
        json!({ "type": "object", "properties": { "data": { "$ref": "https://example.test/output" } } }),
        json!({ "$schema": "https://json-schema.org/draft/2020-12/schema", "type": "object", "properties": {} }),
    ] {
        let mut metadata = synthetic_calendar_metadata();
        metadata[2].output_schema = Some(output);
        assert!(verify_calendar_contract(&metadata, &synthetic_calendar_schemas(), None).is_err());
    }
    let verified =
        verify_calendar_contract(&synthetic_calendar_metadata(), &synthetic_calendar_schemas(), None).unwrap();
    let read = list_calendars_read("account");
    let mut negative = synthetic_calendar_executor(&read, Value::Null, Some("Connected account not found"));
    jget_mut(&mut negative, &["data", "results"]).as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("response", Value::Null);
    jset(&mut negative, &["data", "remote_file_info"], Value::Null);
    verified.executor_response(&negative).unwrap();
    let mut wrong_type = negative.clone();
    jset(&mut wrong_type, &["successful"], json!("true"));
    assert!(verified.executor_response(&wrong_type).is_err());
}

/// ts: absent executor output uses the fixed host contract and declaration changes invalidate bindings
#[test]
fn absent_executor_output_uses_the_fixed_host_contract_and_declaration_changes_invalidate_bindings() {
    let mut metadata = synthetic_calendar_metadata();
    let schemas = synthetic_calendar_schemas();
    let declared = verify_calendar_contract(&metadata, &schemas, None).unwrap();
    metadata[2].output_schema = None;
    let fallback = verify_calendar_contract(&metadata, &schemas, None).unwrap();
    assert_eq!(declared.executor_output_source, "declared");
    assert_eq!(fallback.executor_output_source, "host_contract");
    assert_ne!(declared.contract.executor_schema_hash, fallback.contract.executor_schema_hash);
    assert!(verify_calendar_contract(&metadata, &schemas, Some(&declared.contract)).is_err());
    assert!(verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, Some(&fallback.contract)).is_err());
    let read = list_calendars_read("account");
    fallback.response(&read, &synthetic_calendar_executor(&read, json!({ "items": [] }), None)).unwrap();
    fallback
        .executor_response(&synthetic_calendar_executor(&read, Value::Null, Some("Connected account not found")))
        .unwrap();
}

/// ts: host result invariants apply even when a declared output schema permits anything
#[test]
fn host_result_invariants_apply_even_when_a_declared_output_schema_permits_anything() {
    let mut metadata = synthetic_calendar_metadata();
    metadata[2].output_schema = Some(json!({ "type": "object", "properties": {}, "additionalProperties": true }));
    let verified = verify_calendar_contract(&metadata, &synthetic_calendar_schemas(), None).unwrap();
    let read = list_calendars_read("account");

    let mut contradictory = synthetic_calendar_executor(&read, json!({ "items": [] }), None);
    jset(&mut contradictory, &["data", "error_count"], json!(1));

    let mut with_payload = synthetic_calendar_executor(&read, Value::Null, Some("Connected account not found"));
    jget_mut(&mut with_payload, &["data", "results"]).as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("response", json!({ "items": [] }));

    let mut offloaded = synthetic_calendar_executor(&read, json!({ "items": [] }), None);
    jset(&mut offloaded, &["data", "remote_file_info"], json!({ "path": "not-inline" }));

    let mut wrong_index = synthetic_calendar_executor(&read, json!({ "items": [] }), None);
    jget_mut(&mut wrong_index, &["data", "results"]).as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("index", json!(1));

    let mut extra_result = synthetic_calendar_executor(&read, json!({ "items": [] }), None);
    let first = jget(&extra_result, &["data", "results"]).as_array().unwrap()[0].clone();
    jget_mut(&mut extra_result, &["data", "results"]).as_array_mut().unwrap().push(first);

    for reply in [contradictory, with_payload, offloaded, wrong_index, extra_result] {
        assert!(verified.executor_response(&reply).is_err());
    }
}

/// ts: Calendar executor accepts a complete MCP error JSON failure without making it a successful read
#[test]
fn calendar_executor_accepts_a_complete_mcp_error_json_failure_without_making_it_a_successful_read() {
    let mut metadata = synthetic_calendar_metadata();
    metadata[2].output_schema = None;
    let verified = verify_calendar_contract(&metadata, &synthetic_calendar_schemas(), None).unwrap();
    let read = list_calendars_read("generated-invalid-account");
    let mut failure = synthetic_calendar_executor(&read, Value::Null, Some("Connected account not found"));
    jset(&mut failure, &["successful"], json!(false));
    jset(&mut failure, &["error"], json!("One operation failed"));
    let envelope = json!({ "isError": true, "content": [{ "type": "text", "text": aiden_json::to_string(&failure) }] });
    verified.executor_response(&envelope).unwrap();
    verified.executor_response(&json!({ "isError": true, "structuredContent": failure })).unwrap();
    assert!(verified.response(&read, &envelope).is_err());

    let mutations: [fn(&mut Value); 4] = [
        |value| {
            jset(value, &["data", "success_count"], json!(1));
        },
        |value| {
            jget_mut(value, &["data", "results"]).as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("response", json!({ "items": [] }));
        },
        |value| {
            jget_mut(value, &["data", "results"]).as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("index", json!(1));
        },
        |value| {
            jset(value, &["data", "remote_file_info"], json!({ "path": "private" }));
        },
    ];
    for mutate in mutations {
        let mut changed = failure.clone();
        mutate(&mut changed);
        assert!(
            verified
                .executor_response(&json!({ "isError": true, "content": [{ "type": "text", "text": aiden_json::to_string(&changed) }] }))
                .is_err()
        );
    }
    let success = synthetic_calendar_executor(&read, json!({ "items": [] }), None);
    assert!(verified.executor_response(&json!({ "isError": true, "structuredContent": success })).is_err());
    let mut false_success = success.clone();
    jset(&mut false_success, &["successful"], json!(false));
    assert!(verified.response(&read, &false_success).is_err());
    let mut both = envelope.clone();
    jset(&mut both, &["structuredContent"], success);
    assert!(verified.executor_response(&both).is_err());

    let mut declared = synthetic_calendar_metadata();
    jset(declared[2].output_schema.as_mut().unwrap(), &["properties", "successful", "const"], json!(true));
    assert!(
        verify_calendar_contract(&declared, &synthetic_calendar_schemas(), None)
            .unwrap()
            .executor_response(&envelope)
            .is_err()
    );
}

/// ts: executor rejection exposes only closed extra-field locations and correlated failure facts
#[test]
fn executor_rejection_exposes_only_closed_extra_field_locations_and_correlated_failure_facts() {
    let mut metadata = synthetic_calendar_metadata();
    metadata[2].output_schema = None;
    let verified = verify_calendar_contract(&metadata, &synthetic_calendar_schemas(), None).unwrap();
    let read = list_calendars_read("private-account");
    for error in ["CONNECTED_ACCOUNT_NOT_FOUND", "Account private-account was not found"] {
        let mut action = synthetic_calendar_executor(&read, Value::Null, Some(error));
        jset(&mut action, &["successful"], json!(false));
        jset(&mut action, &["error"], json!("private-error-prose"));
        jset(&mut action, &["log_id"], json!("private-log-value"));
        jset(&mut action, &["data", "request_id"], json!("private-request-value"));
        jset(&mut action, &["data", "private_data_key"], json!({ "credential": "private-credential" }));
        let res0 = jget_mut(&mut action, &["data", "results"]).as_array_mut().unwrap()[0].as_object_mut().unwrap();
        res0.insert("session_id", json!("private-session-value"));
        res0.insert("execution_time", json!(918273645));
        res0.insert("toolkit", json!("private-toolkit-value"));
        res0.insert("private_result_key", json!("private"));
        let rejected = verified
            .executor_response(
                &json!({ "isError": true, "content": [{ "type": "text", "text": aiden_json::to_string(&action) }] }),
            )
            .unwrap_err();
        let facts = rejected.facts.as_ref().unwrap().executor_response.as_ref().unwrap();
        assert_eq!(
            aiden_json::to_value(facts).unwrap(),
            json!({
                "extraFields": {
                    "action": [],
                    "data": ["request_id", "other"],
                    "result": ["session_id", "execution_time", "toolkit", "other"]
                },
                "mcpIsError": true,
                "actionSuccessful": false,
                "oneResult": true,
                "totalOne": true,
                "successZero": true,
                "errorOne": true,
                "indexZero": true,
                "calendarListSlug": true,
                "responseAbsentOrNull": true,
                "itemError": if error == "CONNECTED_ACCOUNT_NOT_FOUND" { "exact_known" } else { "other" }
            })
        );
        let serialized = jstr(facts);
        for secret in [
            "private-account",
            "private-error",
            "private-log",
            "private-request",
            "private_data_key",
            "private_result_key",
            "private-session",
            "private-toolkit",
            "918273645",
            "private-credential",
        ] {
            assert!(!serialized.contains(secret));
        }
    }
}

/// ts: only bounded action-level log metadata is inert in the executor contract
#[test]
fn only_bounded_action_level_log_metadata_is_inert_in_the_executor_contract() {
    let mut metadata = synthetic_calendar_metadata();
    metadata[2].output_schema = None;
    let verified = verify_calendar_contract(&metadata, &synthetic_calendar_schemas(), None).unwrap();
    let read = list_calendars_read("exact-account");
    let mut success = synthetic_calendar_executor(&read, json!({ "items": [] }), None);
    jset(&mut success, &["log_id"], json!("log_synthetic-only"));
    verified.response(&read, &success).unwrap();

    let mut failure = synthetic_calendar_executor(&read, Value::Null, Some("CONNECTED_ACCOUNT_NOT_FOUND"));
    jset(&mut failure, &["successful"], json!(false));
    jset(&mut failure, &["error"], json!("Failed"));
    jset(&mut failure, &["log_id"], json!("log_synthetic-only"));
    verified.executor_response(&json!({ "isError": true, "structuredContent": failure })).unwrap();
    let mut max_log = failure.clone();
    jset(&mut max_log, &["log_id"], json!("x".repeat(256)));
    verified.executor_response(&max_log).unwrap();

    for log_id in [Value::Null, json!(7), json!({}), json!("x".repeat(257))] {
        let mut bad = failure.clone();
        jset(&mut bad, &["log_id"], log_id);
        assert!(verified.executor_response(&bad).is_err());
    }
    for location in ["data", "result"] {
        let mut changed = failure.clone();
        if location == "data" {
            jset(&mut changed, &["data", "log_id"], json!("log_synthetic-only"));
        } else {
            jget_mut(&mut changed, &["data", "results"]).as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("log_id", json!("log_synthetic-only"));
        }
        assert!(verified.executor_response(&changed).is_err());
    }
    let mut extra = failure.clone();
    jset(&mut extra, &["request_id"], json!("still-unsupported"));
    assert!(verified.executor_response(&extra).is_err());
}

/// ts: closed compilation diagnostics distinguish definitions, unknown keywords and schema compiler failures
#[test]
fn closed_compilation_diagnostics_distinguish_definitions_unknown_keywords_and_schema_compiler_failures() {
    let cases = [
        (json!({ "$defs": [] }), "$defs", "schema_structure"),
        (json!({ "definitions": false }), "definitions", "schema_structure"),
        (json!({ "private_unknown_keyword": "private provider prose" }), "other", "unsupported_keyword"),
        (json!({ "required": "private_missing_field" }), "type", "schema_compile"),
        (json!({ "anyOf": vec![json!({ "type": "object" }); 9] }), "anyOf", "schema_structure"),
    ];
    for (extra, keyword, rejection_reason) in cases {
        let mut schemas = synthetic_calendar_schemas();
        let output = jget_mut(&mut schemas, &["data", "tool_schemas", "GOOGLECALENDAR_EVENTS_GET", "output_schema"])
            .as_object_mut()
            .unwrap();
        for (k, v) in extra.as_object().unwrap() {
            output.insert(k.clone(), v.clone());
        }
        let error = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).err().unwrap();
        let facts = error.facts.as_ref().unwrap();
        assert_eq!(facts.keyword, keyword);
        assert_eq!(facts.rejection_reason.as_deref(), Some(rejection_reason));
        assert_eq!(facts.operation.as_deref(), Some("getEvent"));
        assert_eq!(facts.direction.as_deref(), Some("output"));
        let work = facts.work.as_ref().unwrap();
        if keyword == "$defs" || keyword == "definitions" {
            assert_eq!(work.nodes, 0);
        } else {
            assert!(work.nodes > 0 && work.nodes <= 513);
        }
        assert!(work.depth <= 13);
        let serialized = jstr(facts);
        for secret in
            ["private_schema_name", "private provider prose", "private_unknown_keyword", "private_missing_field"]
        {
            assert!(!serialized.contains(secret));
        }
    }
}

/// ts: schema work diagnostics report actual bounded node and depth refusals
#[test]
fn schema_work_diagnostics_report_actual_bounded_node_and_depth_refusals() {
    let mut props = Object::new();
    for index in 0..600 {
        props.insert(format!("private_{index}"), json!({ "type": "string" }));
    }
    let wide = json!({ "type": "object", "properties": Value::Object(props) });
    let mut facts: Option<ComposioWatchSchemaCompileFacts> = None;
    assert!(
        compile_composio_watch_input_schema(
            &wide,
            Some(&mut |value| {
                facts = Some(value);
            })
        )
        .is_err()
    );
    let f = facts.as_ref().unwrap();
    assert_eq!(f.reason, "schema_limit");
    assert_eq!(
        aiden_json::to_value(&f.work).unwrap(),
        json!({ "nodes": 513, "depth": 1, "nodeLimit": 512, "depthLimit": 12 })
    );

    let mut nested = json!({ "type": "string" });
    for _ in 0..14 {
        nested = json!({ "type": "array", "items": nested });
    }
    assert!(
        compile_composio_watch_input_schema(
            &json!({ "type": "object", "properties": { "child": nested } }),
            Some(&mut |value| {
                facts = Some(value);
            })
        )
        .is_err()
    );
    let f2 = facts.as_ref().unwrap();
    assert_eq!(f2.reason, "schema_limit");
    assert_eq!(f2.work.depth, 13);
    assert!(f2.work.nodes <= 513);
}

/// ts: argument and response diagnostics expose only fixed validation keyword, operation and direction
#[test]
fn argument_and_response_diagnostics_expose_only_fixed_validation_keyword_operation_and_direction() {
    let mut schemas = synthetic_calendar_schemas();
    jget_mut(&mut schemas, &["data", "tool_schemas", "GOOGLECALENDAR_EVENTS_GET", "input_schema", "required"])
        .as_array_mut()
        .unwrap()
        .push(json!("private_required_input"));
    let verified = verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap();
    let failure = verified
        .request(&get_event_read("actual-account", "actual-calendar@example.test", "private-event-id"), None)
        .unwrap_err();
    let input = aiden_json::to_value(failure.facts.as_ref().unwrap()).unwrap();
    assert_eq!(
        input,
        json!({ "keyword": "required", "dialect": "missing", "operation": "getEvent", "direction": "input" })
    );

    let mut outputs = synthetic_calendar_schemas();
    jget_mut(&mut outputs, &["data", "tool_schemas", "GOOGLECALENDAR_LIST_CALENDARS", "output_schema", "required"])
        .as_array_mut()
        .unwrap()
        .push(json!("private_required_output"));
    let output_contract = verify_calendar_contract(&synthetic_calendar_metadata(), &outputs, None).unwrap();
    let read = list_calendars_read("actual-account");
    let out_failure =
        output_contract.response(&read, &synthetic_calendar_executor(&read, json!({ "items": [] }), None)).unwrap_err();
    let out_facts = out_failure.facts.as_ref().unwrap();
    let mut out_core = aiden_json::to_value(out_facts).unwrap();
    out_core.as_object_mut().unwrap().remove("pageShape");
    assert_eq!(
        out_core,
        json!({ "keyword": "required", "dialect": "missing", "operation": "listCalendars", "direction": "output" })
    );
    assert_eq!(
        jget(
            out_facts.page_shape.as_ref().unwrap().locations.as_ref().unwrap(),
            &["root", "collections", "items", "count"]
        ),
        &json!(0)
    );
    let combined = jstr(&json!([input, aiden_json::to_value(out_facts).unwrap()]));
    for secret in [
        "private_required_input",
        "private_required_output",
        "private-event-id",
        "actual-calendar",
        "instancePath",
        "schemaPath",
        "params",
    ] {
        assert!(!combined.contains(secret));
    }
}

/// ts: Calendar outputs enforce nested shared local definitions for both supported root containers
#[test]
fn calendar_outputs_enforce_nested_shared_local_definitions_for_both_supported_root_containers() {
    let read = list_calendars_read("actual-account");
    for container in ["$defs", "definitions"] {
        let mut root = Object::new();
        root.insert("type", Value::from("object"));
        root.insert(
            "properties",
            json!({
                "items": {
                    "$ref": format!("#/{container}/CalendarList"),
                    "title": "inert ref title",
                    "default": { "$ref": "https://example.test/not-a-schema" },
                    "examples": [{ "definitions": { "ignored": { "format": "unknown" } } }]
                },
                "featured": { "$ref": format!("#/{container}/Calendar") }
            }),
        );
        root.insert("required", json!(["items"]));
        root.insert("additionalProperties", Value::Bool(false));
        root.insert(
            container,
            json!({
                "Identifier": { "type": "string", "minLength": 5 },
                "Calendar": {
                    "type": "object",
                    "properties": {
                        "id": { "$ref": format!("#/{container}/Identifier") },
                        "accessRole": { "type": "string", "enum": ["reader", "owner"] }
                    },
                    "required": ["id", "accessRole"],
                    "additionalProperties": false
                },
                "CalendarList": { "type": "array", "items": { "$ref": format!("#/{container}/Calendar") } }
            }),
        );
        let (_, verified) = local_output(Value::Object(root));
        let verified = verified.unwrap();
        let response = json!({
            "items": [{ "id": "calendar@example.test", "accessRole": "reader" }],
            "featured": { "id": "other@example.test", "accessRole": "owner" }
        });
        let original = aiden_json::to_string(&response);
        verified.response(&read, &synthetic_calendar_executor(&read, response.clone(), None)).unwrap();
        assert_eq!(aiden_json::to_string(&response), original);
        for invalid in [
            json!({ "items": [{ "id": 42, "accessRole": "reader" }] }),
            json!({ "items": [{ "id": "tiny", "accessRole": "reader" }] }),
            json!({ "items": [{ "id": "calendar@example.test", "accessRole": "freeBusyReader" }] }),
            json!({ "items": [], "featured": { "id": 42, "accessRole": "owner" } }),
        ] {
            assert!(verified.response(&read, &synthetic_calendar_executor(&read, invalid, None)).is_err());
        }
    }
}

/// ts: safe unused definitions are audited but the ORIGINAL schema still controls drift detection
#[test]
fn safe_unused_definitions_are_audited_but_the_original_schema_still_controls_drift_detection() {
    let (mut schemas, accepted) = local_output(json!({
        "type": "object",
        "properties": { "items": { "type": "array" } },
        "required": ["items"],
        "$defs": { "Unused": { "type": "string", "minLength": 5 } }
    }));
    let accepted = accepted.unwrap();
    jset(
        &mut schemas,
        &["data", "tool_schemas", "GOOGLECALENDAR_LIST_CALENDARS", "output_schema", "$defs", "Unused", "title"],
        json!("unused annotation changed"),
    );
    assert!(verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, Some(&accepted.contract)).is_err());
}

/// ts: cycles, dangling targets, external/anchor/escaped pointers and prototype lookup are refused
#[test]
fn cycles_dangling_targets_external_anchor_escaped_pointers_and_prototype_lookup_are_refused() {
    let cases = [
        ("#/$defs/A", json!({ "A": { "$ref": "#/$defs/A" } }), "cycle"),
        ("#/$defs/A", json!({ "A": { "$ref": "#/$defs/B" }, "B": { "$ref": "#/$defs/A" } }), "cycle"),
        ("#/$defs/Missing", json!({}), "missing_target"),
        ("#/$defs/toString", json!({}), "missing_target"),
        ("https://example.test/schema#/$defs/A", json!({}), "unsupported_reference"),
        ("#anchor", json!({}), "unsupported_reference"),
        ("#", json!({}), "unsupported_reference"),
        ("#/$defs/A/properties/x", json!({}), "unsupported_reference"),
        ("#/$defs/A~1B", json!({}), "unsupported_reference"),
        ("#/$defs/%41", json!({}), "unsupported_reference"),
        ("#/$defs/../A", json!({}), "unsupported_reference"),
        ("#/$defs/__proto__", json!({}), "unsupported_reference"),
        ("#/properties/items", json!({}), "unsupported_reference"),
    ];
    for (reference, definitions, expected) in cases {
        let (_, res) = local_output(json!({
            "type": "object",
            "properties": { "items": { "$ref": reference } },
            "$defs": definitions
        }));
        let err = res.err().unwrap();
        let facts = err.facts.as_ref().unwrap();
        assert_eq!(facts.reference_failure.as_deref(), Some(expected));
        assert_eq!(facts.keyword, "$ref");
    }
    let proto_val: Value =
        serde_json::from_str(r#"{"type":"object","properties":{},"$defs":{"__proto__":{"polluted":true}}}"#).unwrap();
    let (_, proto_res) = local_output(proto_val);
    assert!(proto_res.is_err());
}

/// ts: reference constraints are never merged or ignored; nonvalidating annotations remain inert
#[test]
fn reference_constraints_are_never_merged_or_ignored_nonvalidating_annotations_remain_inert() {
    for sibling in [
        json!({ "type": "array" }),
        json!({ "minItems": 1 }),
        json!({ "required": ["items"] }),
        json!({ "allOf": [] }),
        json!({ "$id": "https://example.test/id" }),
    ] {
        let mut items = Object::new();
        items.insert("$ref", Value::from("#/$defs/Array"));
        for (k, v) in sibling.as_object().unwrap() {
            items.insert(k.clone(), v.clone());
        }
        let (_, res) = local_output(json!({
            "type": "object",
            "properties": { "items": Value::Object(items) },
            "$defs": { "Array": { "type": "array" } }
        }));
        let err = res.err().unwrap();
        assert_eq!(err.facts.as_ref().unwrap().reference_failure.as_deref(), Some("reference_siblings"));
    }
}

/// ts: unsafe targets are rejected even when their definitions are never referenced
#[test]
fn unsafe_targets_are_rejected_even_when_their_definitions_are_never_referenced() {
    for used in [true, false] {
        for target in [
            json!({ "type": "string", "pattern": "(a+)+$" }),
            json!({ "type": "string", "format": "custom" }),
            json!({ "type": "string", "$id": "https://example.test/id" }),
            json!({ "type": "string", "$schema": "http://json-schema.org/draft-07/schema#" }),
            json!({ "$ref": "https://example.test/remote" }),
            json!({ "type": "object", "properties": {}, "$defs": { "Nested": { "type": "string" } } }),
            json!({ "type": "string", "$dynamicRef": "#dynamic" }),
            json!({ "type": "string", "$anchor": "dynamic" }),
        ] {
            let items = if used { json!({ "$ref": "#/$defs/Target" }) } else { json!({ "type": "array" }) };
            let (_, res) = local_output(json!({
                "type": "object",
                "properties": { "items": items },
                "$defs": { "Target": target }
            }));
            assert!(res.is_err());
        }
    }
}

/// ts: local definitions never widen Search, GetSchemas, executor or upstream INPUT compilation
#[test]
fn local_definitions_never_widen_search_get_schemas_executor_or_upstream_input_compilation() {
    let addition = json!({ "Safe": { "type": "string" } });
    let mut search = synthetic_calendar_metadata();
    jset(search[0].input_schema.as_mut().unwrap(), &["$defs"], addition.clone());
    assert!(build_calendar_search_request(&search).is_err());

    let mut get_schemas = synthetic_calendar_metadata();
    jset(get_schemas[1].input_schema.as_mut().unwrap(), &["$defs"], addition.clone());
    assert!(build_calendar_schemas_request(&get_schemas, None).is_err());

    let mut exec_in = synthetic_calendar_metadata();
    jset(exec_in[2].input_schema.as_mut().unwrap(), &["$defs"], addition.clone());
    assert!(verify_calendar_contract(&exec_in, &synthetic_calendar_schemas(), None).is_err());

    let mut exec_out = synthetic_calendar_metadata();
    jset(exec_out[2].output_schema.as_mut().unwrap(), &["$defs"], addition.clone());
    assert!(verify_calendar_contract(&exec_out, &synthetic_calendar_schemas(), None).is_err());

    let mut upstream = synthetic_calendar_schemas();
    jset(&mut upstream, &["data", "tool_schemas", "GOOGLECALENDAR_EVENTS_GET", "input_schema", "$defs"], addition);
    assert!(verify_calendar_contract(&synthetic_calendar_metadata(), &upstream, None).is_err());

    let (_, dialect) = local_output(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "properties": { "items": { "$ref": "#/$defs/Array" } },
        "$defs": { "Array": { "type": "array" } }
    }));
    assert!(dialect.is_err());
}

/// ts: acyclic reference amplification hits the existing expanded node/depth limits
#[test]
fn acyclic_reference_amplification_hits_the_existing_expanded_node_depth_limits() {
    let mut definitions = Object::new();
    definitions.insert("L0", json!({ "type": "string" }));
    for index in 1..=9 {
        definitions.insert(
            format!("L{index}"),
            json!({
                "type": "object",
                "properties": {
                    "left": { "$ref": format!("#/$defs/L{}", index - 1) },
                    "right": { "$ref": format!("#/$defs/L{}", index - 1) }
                }
            }),
        );
    }
    let (_, wide) = local_output(json!({
        "type": "object",
        "properties": { "payload": { "$ref": "#/$defs/L9" } },
        "$defs": Value::Object(definitions)
    }));
    let err = wide.err().unwrap();
    let facts = err.facts.as_ref().unwrap();
    assert_eq!(facts.reference_failure.as_deref(), Some("expansion_limit"));
    assert_eq!(facts.rejection_reason.as_deref(), Some("schema_limit"));
    assert_eq!(facts.work.as_ref().unwrap().nodes, 513);

    let mut deep = Object::new();
    deep.insert("L0", json!({ "type": "string" }));
    for index in 1..=13 {
        deep.insert(
            format!("L{index}"),
            json!({ "type": "array", "items": { "$ref": format!("#/$defs/L{}", index - 1) } }),
        );
    }
    let (_, depth) = local_output(json!({
        "type": "object",
        "properties": { "payload": { "$ref": "#/$defs/L13" } },
        "$defs": Value::Object(deep)
    }));
    assert_eq!(depth.err().unwrap().facts.as_ref().unwrap().work.as_ref().unwrap().depth, 13);
}

/// ts: repeated inert annotations also obey the expanded byte budget
#[test]
fn repeated_inert_annotations_also_obey_the_expanded_byte_budget() {
    let (_, res) = local_output(json!({
        "type": "object",
        "properties": {
            "a": { "$ref": "#/$defs/Annotated" },
            "b": { "$ref": "#/$defs/Annotated" },
            "c": { "$ref": "#/$defs/Annotated" }
        },
        "$defs": { "Annotated": { "type": "string", "examples": ["x".repeat(90_000)] } }
    }));
    let err = res.err().unwrap();
    let facts = err.facts.as_ref().unwrap();
    assert_eq!(facts.reference_failure.as_deref(), Some("expansion_limit"));
    assert!(facts.work.as_ref().unwrap().nodes < 513);
}

/// ts: shared expansion byte budget rejects combined schema and unused audit overflow
#[test]
fn shared_expansion_byte_budget_rejects_combined_schema_and_unused_audit_overflow() {
    for annotation in ["x".repeat(80_000), "\u{0001}".repeat(14_000)] {
        let schema = used_and_unused_annotation_schema(&annotation);
        assert!(aiden_json::to_string(&schema).len() < 256 * 1024);
        let (_, res) = local_output(schema);
        assert_eq!(res.err().unwrap().facts.as_ref().unwrap().reference_failure.as_deref(), Some("expansion_limit"));
    }
}

/// ts: shared expansion byte budget accepts schema and unused audit below the combined limit
#[test]
fn shared_expansion_byte_budget_accepts_schema_and_unused_audit_below_the_combined_limit() {
    let read = list_calendars_read("actual-account");
    for annotation in ["x".repeat(60_000), "\u{0001}".repeat(9_000)] {
        let schema = used_and_unused_annotation_schema(&annotation);
        let expanded = normalize_composio_calendar_output_schema(&schema).unwrap();
        let audit = expanded.audit.as_ref().unwrap();
        let combined_bytes = aiden_json::to_string(&expanded.schema).len() + aiden_json::to_string(audit).len();
        assert!(combined_bytes > 200_000 && combined_bytes <= 256 * 1024);
        let (_, verified) = local_output(schema);
        let verified = verified.unwrap();
        verified
            .response(&read, &synthetic_calendar_executor(&read, json!({ "one": "valid", "two": "also valid" }), None))
            .unwrap();
        assert!(verified.response(&read, &synthetic_calendar_executor(&read, json!({ "one": 42 }), None)).is_err());
    }
}
