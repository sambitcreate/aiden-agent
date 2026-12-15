//! port-of: main/services/bot-routine-events/composio-calendar-read-check.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::composio_calendar_call_diagnostics::CalendarCallError;
use aiden_bot_routine_events::composio_calendar_contract::verify_calendar_contract;
use aiden_bot_routine_events::composio_calendar_read_check::{
    CheckOptions, ComposioCalendarReadCheckPort, ComposioCalendarReadCheckPublicResult, check_composio_calendar_read,
    public_composio_calendar_read_check_result,
};
use aiden_bot_routine_events::connector_watch_composio::ComposioCalendarRead;
use aiden_bot_routine_events::util::AbortSignal;
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Object, Value, json};

use crate::support::{
    synthetic_calendar_executor, synthetic_calendar_metadata, synthetic_calendar_schemas, synthetic_calendar_search,
};

// 2026-11-04T15:00:00Z in epoch ms
const NOW: i64 = 1_793_804_400_000;
const ACTUAL_ACCOUNT: &str = "ca_syntheticactive00001";

fn observed_event() -> Value {
    json!({
        "id": "actual-observed-event",
        "status": "confirmed",
        "summary": "Private timed event",
        "recurringEventId": "actual-series",
        "originalStartTime": { "dateTime": "2026-11-04T18:00:00Z" },
        "start": { "dateTime": "2026-11-04T18:00:00Z" },
        "end": { "dateTime": "2026-11-04T18:15:00Z" }
    })
}

fn default_read_calendar(read: &ComposioCalendarRead) -> Value {
    let account_id = match read {
        ComposioCalendarRead::ListCalendars { account_id, .. }
        | ComposioCalendarRead::ListEvents { account_id, .. }
        | ComposioCalendarRead::GetEvent { account_id, .. } => account_id.as_str(),
    };
    if account_id != ACTUAL_ACCOUNT {
        return synthetic_calendar_executor(read, Value::Null, Some("Connected account not found"));
    }
    match read {
        ComposioCalendarRead::ListCalendars { .. } => synthetic_calendar_executor(
            read,
            json!({ "items": [{ "id": "calendar@example.test", "summary": "Synthetic calendar title", "accessRole": "reader" }] }),
            None,
        ),
        ComposioCalendarRead::ListEvents { .. } => {
            synthetic_calendar_executor(read, json!({ "items": [observed_event()] }), None)
        }
        ComposioCalendarRead::GetEvent { .. } => synthetic_calendar_executor(read, observed_event(), None),
    }
}

struct Fixture {
    metadata: Arc<Mutex<Vec<BotMcpRemoteTool>>>,
    schemas: Arc<Mutex<Value>>,
    search: Arc<Mutex<Value>>,
    reads: Arc<Mutex<Vec<ComposioCalendarRead>>>,
    meta_calls: Arc<Mutex<Vec<String>>>,
    port: ComposioCalendarReadCheckPort,
}

fn fixture() -> Fixture {
    let metadata = Arc::new(Mutex::new(synthetic_calendar_metadata()));
    let schemas = Arc::new(Mutex::new(synthetic_calendar_schemas()));
    let search = Arc::new(Mutex::new(synthetic_calendar_search(&[ACTUAL_ACCOUNT])));
    let reads = Arc::new(Mutex::new(Vec::new()));
    let meta_calls = Arc::new(Mutex::new(Vec::new()));

    let m = metadata.clone();
    let sc = schemas.clone();
    let se = search.clone();
    let mc = meta_calls.clone();
    let rd = reads.clone();

    let port = ComposioCalendarReadCheckPort {
        list: Arc::new(move || {
            let m = m.clone();
            Box::pin(async move { Ok(m.lock().unwrap().clone()) })
        }),
        call: Arc::new(move |tool, args| {
            let sc = sc.clone();
            let se = se.clone();
            let mc = mc.clone();
            Box::pin(async move {
                mc.lock().unwrap().push(tool.clone());
                if tool == "COMPOSIO_SEARCH_TOOLS" {
                    return Ok(se.lock().unwrap().clone());
                }
                assert_eq!(
                    args.get("tool_slugs").unwrap(),
                    &json!([
                        "GOOGLECALENDAR_LIST_CALENDARS",
                        "GOOGLECALENDAR_EVENTS_LIST",
                        "GOOGLECALENDAR_EVENTS_GET"
                    ])
                );
                Ok(sc.lock().unwrap().clone())
            })
        }),
        read_calendar: Some(Arc::new(move |read, _session| {
            let rd = rd.clone();
            Box::pin(async move {
                rd.lock().unwrap().push(read.clone());
                Ok(default_read_calendar(&read))
            })
        })),
    };

    Fixture { metadata, schemas, search, reads, meta_calls, port }
}

fn options() -> CheckOptions {
    CheckOptions {
        signal: AbortSignal::new(),
        current: Arc::new(|| Box::pin(async { Ok(()) })),
        now: Some(NOW),
        timeout_ms: None,
    }
}

fn jstr<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap()
}

fn read_account_id(read: &ComposioCalendarRead) -> &str {
    match read {
        ComposioCalendarRead::ListCalendars { account_id, .. }
        | ComposioCalendarRead::ListEvents { account_id, .. }
        | ComposioCalendarRead::GetEvent { account_id, .. } => account_id.as_str(),
    }
}

fn to_public(
    r: &aiden_bot_routine_events::composio_calendar_read_check::ComposioCalendarReadCheckResult,
) -> ComposioCalendarReadCheckPublicResult {
    public_composio_calendar_read_check_result(&ComposioCalendarReadCheckPublicResult {
        available: r.available,
        checked_at: r.checked_at,
        status: r.status.clone(),
        code: r.code.clone(),
        message: r.message.clone(),
    })
}

/// ts: foreground check proves unknown-account rejection before explicit-account/calendar read
#[tokio::test]
async fn foreground_check_proves_unknown_account_rejection_before_explicit_account_calendar_read() {
    let f = fixture();
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "verified");
    assert!(!result.available);
    assert!(result.private_proof.invalid_account_rejected);
    assert_eq!(result.private_proof.executor_output_source.as_deref(), Some("declared"));
    assert_eq!(*f.meta_calls.lock().unwrap(), vec!["COMPOSIO_SEARCH_TOOLS", "COMPOSIO_GET_TOOL_SCHEMAS"]);
    let reads = f.reads.lock().unwrap().clone();
    let kinds: Vec<&str> = reads.iter().map(ComposioCalendarRead::kind_str).collect();
    assert_eq!(kinds, vec!["listCalendars", "listCalendars", "listEvents", "getEvent"]);
    assert_ne!(read_account_id(&reads[0]), ACTUAL_ACCOUNT);
    let neg_id = read_account_id(&reads[0]);
    assert!(neg_id.starts_with("ca_") && neg_id[3..].bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_eq!(read_account_id(&reads[1]), ACTUAL_ACCOUNT);
    match &reads[2] {
        ComposioCalendarRead::ListEvents { calendar_id, time_min, time_max, .. } => {
            assert_eq!(calendar_id, "calendar@example.test");
            let t0 = time::OffsetDateTime::parse(time_min, &time::format_description::well_known::Rfc3339).unwrap();
            let t1 = time::OffsetDateTime::parse(time_max, &time::format_description::well_known::Rfc3339).unwrap();
            assert_eq!((t1 - t0).whole_milliseconds(), 24 * 60 * 60_000);
        }
        other => panic!("expected listEvents, got {other:?}"),
    }
    assert_eq!(
        reads[3],
        ComposioCalendarRead::GetEvent {
            account_id: ACTUAL_ACCOUNT.to_owned(),
            calendar_id: "calendar@example.test".to_owned(),
            event_id: "actual-observed-event".to_owned(),
            timezone: "UTC".to_owned(),
        }
    );
    let evidence = jstr(&result);
    for secret in [
        ACTUAL_ACCOUNT,
        "calendar@example.test",
        "actual-observed-event",
        "Private timed event",
        "actual-series",
        "secret-owner",
        "Synthetic calendar title",
        "synthetic-private-session",
        "GOOGLECALENDAR_EVENTS_GET",
        "input_schema",
    ] {
        assert!(!evidence.contains(secret), "leaked {secret}");
    }
    assert_eq!(
        aiden_json::to_value(&result.private_proof.counts).unwrap(),
        json!({ "activeAccounts": 1, "calendars": 1, "events": 1, "gets": 1 })
    );
    assert!(result.private_proof.calls.get);
}

/// ts: a real-account list type mismatch preserves completed negative proof and stops events and GET
#[tokio::test]
async fn a_real_account_list_type_mismatch_preserves_completed_negative_proof_and_stops_events_and_get() {
    let mut f = fixture();
    let rd = f.reads.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let mut reply = default_read_calendar(&read);
            if read_account_id(&read) == ACTUAL_ACCOUNT && matches!(read, ComposioCalendarRead::ListCalendars { .. }) {
                reply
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
                    .get_mut("response")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("error", Value::Null);
            }
            Ok(reply)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "invalid_response");
    assert!(result.private_proof.invalid_account_rejected);
    assert_eq!(result.private_proof.calls.calendars, 1);
    assert_eq!(result.private_proof.calls.events, 0);
    assert!(!result.private_proof.calls.get);
    assert_eq!(f.reads.lock().unwrap().len(), 2);
    let cf = result.private_proof.contract_failure.as_ref().unwrap();
    assert_eq!(cf.stage, "read_response");
    assert_eq!(
        aiden_json::to_value(cf.facts.as_ref().unwrap().type_mismatch.as_ref().unwrap()).unwrap(),
        json!({
            "expected": ["string"],
            "actual": "null",
            "path": ["error"],
            "truncated": false,
            "declaration": { "required": false, "default": "missing", "nullableAllowed": false }
        })
    );
    assert!(!jstr(&result).contains(ACTUAL_ACCOUNT));
    assert!(!jstr(&to_public(&result)).contains("privateProof"));
}

/// ts: inert metadata compatibility preserves original semantic source and exact event/GET verification
#[tokio::test]
async fn inert_metadata_compatibility_preserves_original_semantic_source_and_exact_event_get_verification() {
    let mut f = fixture();
    f.schemas
        .lock()
        .unwrap()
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
        .get_mut("GOOGLECALENDAR_LIST_CALENDARS")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "output_schema",
            json!({
                "type": "object",
                "properties": {
                    "successful": { "type": "boolean" },
                    "error": { "type": "null" },
                    "data": {
                        "type": "object",
                        "properties": {
                            "aux_note": { "type": "string" },
                            "items": { "type": "array", "items": { "type": "object" } }
                        }
                    }
                }
            }),
        );
    let rd = f.reads.clone();
    let returned = Arc::new(Mutex::new(None::<Value>));
    let before = Arc::new(Mutex::new(None::<Value>));
    let ret = returned.clone();
    let bef = before.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        let ret = ret.clone();
        let bef = bef.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let mut reply = default_read_calendar(&read);
            if read_account_id(&read) == ACTUAL_ACCOUNT && matches!(read, ComposioCalendarRead::ListCalendars { .. }) {
                let item = reply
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
                let mut inner = item.get("response").unwrap().as_object().unwrap().clone();
                inner.insert("aux_note", Value::Null);
                item.insert("response", json!({ "successful": true, "error": null, "data": Value::Object(inner) }));
                *ret.lock().unwrap() = Some(reply.clone());
                *bef.lock().unwrap() = Some(reply.clone());
            }
            Ok(reply)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "verified");
    assert!(!result.available);
    assert_eq!(*returned.lock().unwrap(), *before.lock().unwrap());
    assert_eq!(
        aiden_json::to_value(&result.private_proof.counts).unwrap(),
        json!({ "activeAccounts": 1, "calendars": 1, "events": 1, "gets": 1 })
    );
    assert_eq!(read_account_id(&f.reads.lock().unwrap()[1]), ACTUAL_ACCOUNT);
    assert_eq!(f.reads.lock().unwrap().len(), 4);
    let s = jstr(&result);
    for secret in ["aux_note", ACTUAL_ACCOUNT, "calendar@example.test", "actual-observed-event"] {
        assert!(!s.contains(secret));
    }
}

/// ts: explicit null page ends preserve exact source/event/GET proof and original cursor values
#[tokio::test]
async fn explicit_null_page_ends_preserve_exact_source_event_get_proof_and_original_cursor_values() {
    let mut f = fixture();
    let rd = f.reads.clone();
    let replies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let snapshots = Arc::new(Mutex::new(Vec::<Value>::new()));
    let rep = replies.clone();
    let snap = snapshots.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        let rep = rep.clone();
        let snap = snap.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let mut reply = default_read_calendar(&read);
            if read_account_id(&read) == ACTUAL_ACCOUNT
                && matches!(read, ComposioCalendarRead::ListCalendars { .. } | ComposioCalendarRead::ListEvents { .. })
            {
                reply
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
                    .get_mut("response")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("nextPageToken", Value::Null);
                rep.lock().unwrap().push(reply.clone());
                snap.lock().unwrap().push(reply.clone());
            }
            Ok(reply)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "verified");
    assert!(!result.available);
    assert_eq!(f.reads.lock().unwrap().len(), 4);
    assert_eq!(
        aiden_json::to_value(&result.private_proof.counts).unwrap(),
        json!({ "activeAccounts": 1, "calendars": 1, "events": 1, "gets": 1 })
    );
    assert_eq!(*replies.lock().unwrap(), *snapshots.lock().unwrap());
    assert!(!jstr(&result).contains(ACTUAL_ACCOUNT));
}

/// ts: current declared calendars collection completes exact-account discovery and event/GET proof without rewriting replies
#[tokio::test]
async fn current_declared_calendars_collection_completes_exact_account_discovery_and_event_get_proof_without_rewriting_replies()
 {
    let mut f = fixture();
    f.schemas
        .lock()
        .unwrap()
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
        .get_mut("GOOGLECALENDAR_LIST_CALENDARS")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "output_schema",
            json!({
                "type": "object",
                "properties": {
                    "successful": { "type": "boolean" },
                    "data": {
                        "type": "object",
                        "properties": {
                            "calendars": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string" },
                                        "accessRole": { "type": "string" },
                                        "summary": { "type": "string" }
                                    }
                                }
                            },
                            "next_page_token": { "type": "string" }
                        }
                    }
                }
            }),
        );
    let rd = f.reads.clone();
    let returned = Arc::new(Mutex::new(None::<Value>));
    let before = Arc::new(Mutex::new(None::<Value>));
    let ret = returned.clone();
    let bef = before.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        let ret = ret.clone();
        let bef = bef.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let mut reply = default_read_calendar(&read);
            if read_account_id(&read) == ACTUAL_ACCOUNT && matches!(read, ComposioCalendarRead::ListCalendars { .. }) {
                reply.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap().get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert(
                        "response",
                        json!({
                            "successful": true,
                            "data": {
                                "calendars": [{ "id": "calendar@example.test", "accessRole": "reader", "summary": "Private calendar" }],
                                "next_page_token": null
                            }
                        }),
                    );
                *ret.lock().unwrap() = Some(reply.clone());
                *bef.lock().unwrap() = Some(reply.clone());
            }
            Ok(reply)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "verified");
    assert!(!result.available);
    assert!(result.private_proof.invalid_account_rejected);
    assert_eq!(
        aiden_json::to_value(&result.private_proof.counts).unwrap(),
        json!({ "activeAccounts": 1, "calendars": 1, "events": 1, "gets": 1 })
    );
    assert_eq!(f.reads.lock().unwrap().len(), 4);
    assert_eq!(*returned.lock().unwrap(), *before.lock().unwrap());
    match &f.reads.lock().unwrap()[2] {
        ComposioCalendarRead::ListEvents { calendar_id, .. } => assert_eq!(calendar_id, "calendar@example.test"),
        other => panic!("expected listEvents, got {other:?}"),
    }
    let s = jstr(&result);
    for secret in [ACTUAL_ACCOUNT, "calendar@example.test", "Private calendar", "actual-observed-event"] {
        assert!(!s.contains(secret));
    }
}

/// ts: optional inert null event-record strings preserve the original observed event and complete exact GET proof
#[tokio::test]
async fn optional_inert_null_event_record_strings_preserve_the_original_observed_event_and_complete_exact_get_proof() {
    let mut f = fixture();
    f.schemas
        .lock()
        .unwrap()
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
        .get_mut("GOOGLECALENDAR_EVENTS_LIST")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "output_schema",
            json!({
                "type": "object",
                "properties": {
                    "successful": { "type": "boolean" },
                    "data": {
                        "type": "object",
                        "properties": {
                            "items": {
                                "type": "array",
                                "minItems": 0,
                                "maxItems": 50,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string" },
                                        "status": { "type": "string" },
                                        "summary": { "type": "string" },
                                        "start": { "type": "object" },
                                        "end": { "type": "object" },
                                        "aux_note": { "type": "string" }
                                    },
                                    "required": ["id", "status", "start", "end"]
                                }
                            }
                        }
                    }
                }
            }),
        );
    let rd = f.reads.clone();
    let returned = Arc::new(Mutex::new(None::<Value>));
    let before = Arc::new(Mutex::new(None::<Value>));
    let ret = returned.clone();
    let bef = before.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        let ret = ret.clone();
        let bef = bef.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let mut reply = default_read_calendar(&read);
            if read_account_id(&read) == ACTUAL_ACCOUNT && matches!(read, ComposioCalendarRead::ListEvents { .. }) {
                let mut ev = observed_event();
                ev.as_object_mut().unwrap().insert("aux_note", Value::Null);
                reply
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
                    .insert("response", json!({ "successful": true, "data": { "items": [ev] } }));
                *ret.lock().unwrap() = Some(reply.clone());
                *bef.lock().unwrap() = Some(reply.clone());
            }
            Ok(reply)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "verified");
    assert!(!result.available);
    assert!(result.private_proof.invalid_account_rejected);
    assert_eq!(
        aiden_json::to_value(&result.private_proof.counts).unwrap(),
        json!({ "activeAccounts": 1, "calendars": 1, "events": 1, "gets": 1 })
    );
    assert_eq!(*returned.lock().unwrap(), *before.lock().unwrap());
    match &f.reads.lock().unwrap()[3] {
        ComposioCalendarRead::GetEvent { event_id, .. } => assert_eq!(event_id, "actual-observed-event"),
        other => panic!("expected getEvent, got {other:?}"),
    }
    let s = jstr(&result);
    for secret in ["aux_note", ACTUAL_ACCOUNT, "actual-observed-event", "Private timed event"] {
        assert!(!s.contains(secret));
    }
}

/// ts: coherent MCP error JSON proves only an exact known failed-account item
#[tokio::test]
async fn coherent_mcp_error_json_proves_only_an_exact_known_failed_account_item() {
    for (error, accepted) in [
        ("CONNECTED_ACCOUNT_NOT_FOUND", true),
        ("No active connected account found", false),
        ("Account ca_private_secret not found", false),
        ("permission denied", false),
    ] {
        let mut f = fixture();
        f.metadata.lock().unwrap()[2].output_schema = None;
        let rd = f.reads.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let rd = rd.clone();
            Box::pin(async move {
                rd.lock().unwrap().push(read.clone());
                if read_account_id(&read) == ACTUAL_ACCOUNT {
                    return Ok(default_read_calendar(&read));
                }
                let mut action = synthetic_calendar_executor(&read, Value::Null, Some(error));
                action.as_object_mut().unwrap().insert("successful", Value::Bool(false));
                action.as_object_mut().unwrap().insert("error", Value::from("Operation failed"));
                Ok(json!({ "isError": true, "content": [{ "type": "text", "text": aiden_json::to_string(&action) }] }))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, if accepted { "verified" } else { "invalid_account_unverified" }, "{error}");
        assert_eq!(result.private_proof.invalid_account_rejected, accepted);
        let neg = result.private_proof.negative.as_ref().unwrap();
        assert!(neg.result.slug_matches);
        assert!(neg.result.index_matches);
        assert_eq!(neg.data.error_count, Some(1));
        assert_eq!(f.reads.lock().unwrap().len(), if accepted { 4 } else { 1 });
        assert!(!jstr(&result).contains("ca_private_secret"));
    }
}

/// ts: MCP error flag cannot hide an invalid correlation, payload or success behind an exact account error
#[tokio::test]
async fn mcp_error_flag_cannot_hide_an_invalid_correlation_payload_or_success_behind_an_exact_account_error() {
    let mutations: [fn(&mut Value); 4] = [
        |action| {
            action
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
                .insert("tool_slug", json!("GOOGLECALENDAR_EVENTS_LIST"));
        },
        |action| {
            action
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
                .insert("index", json!(1));
        },
        |action| {
            action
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
                .insert("response", json!({ "items": [{ "id": "default-account-leak" }] }));
        },
        |action| {
            let d = action.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            d.insert("total_count", json!(2));
            d.insert("success_count", json!(1));
        },
    ];
    for mutate in mutations {
        let mut f = fixture();
        f.metadata.lock().unwrap()[2].output_schema = None;
        let rd = f.reads.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let rd = rd.clone();
            Box::pin(async move {
                rd.lock().unwrap().push(read.clone());
                let mut action = synthetic_calendar_executor(&read, Value::Null, Some("CONNECTED_ACCOUNT_NOT_FOUND"));
                action.as_object_mut().unwrap().insert("successful", Value::Bool(false));
                action.as_object_mut().unwrap().insert("error", Value::from("Failed"));
                mutate(&mut action);
                Ok(json!({ "isError": true, "content": [{ "type": "text", "text": aiden_json::to_string(&action) }] }))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_ne!(result.code, "verified");
        assert!(!result.private_proof.invalid_account_rejected);
        assert_eq!(f.reads.lock().unwrap().len(), 1);
        assert_eq!(result.private_proof.calls.calendars, 0);
        assert_eq!(result.private_proof.calls.events, 0);
        assert!(!result.private_proof.calls.get);
        assert!(!jstr(&result).contains("default-account-leak"));
    }
}

/// ts: a host rejection before returning the negative reply preserves closed extra-field facts without routing proof
#[tokio::test]
async fn a_host_rejection_before_returning_the_negative_reply_preserves_closed_extra_field_facts_without_routing_proof()
{
    let mut f = fixture();
    f.metadata.lock().unwrap()[2].output_schema = None;
    let host =
        Arc::new(verify_calendar_contract(&f.metadata.lock().unwrap(), &f.schemas.lock().unwrap(), None).unwrap());
    let rd = f.reads.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        let host = host.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let mut action = synthetic_calendar_executor(&read, Value::Null, Some("No active connected account found"));
            let obj = action.as_object_mut().unwrap();
            obj.insert("successful", Value::Bool(false));
            obj.insert("error", Value::from("private-top-error"));
            obj.insert("log_id", Value::from("private-log-id"));
            obj.insert("private_extra", Value::from("private-extra-value"));
            let reply =
                json!({ "isError": true, "content": [{ "type": "text", "text": aiden_json::to_string(&action) }] });
            if let Err(err) = host.executor_response(&reply) {
                return Err(CalendarCallError::contract(err));
            }
            Ok(reply)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "unsupported_contract");
    assert!(!result.private_proof.invalid_account_rejected);
    assert_eq!(f.reads.lock().unwrap().len(), 1);
    assert_eq!(result.private_proof.calls.calendars, 0);
    assert!(result.private_proof.negative.is_none());
    let facts = result
        .private_proof
        .contract_failure
        .as_ref()
        .unwrap()
        .facts
        .as_ref()
        .unwrap()
        .executor_response
        .as_ref()
        .unwrap();
    assert_eq!(facts.extra_fields.action, vec!["other".to_owned()]);
    assert!(facts.mcp_is_error);
    assert!(
        facts.one_result
            && facts.total_one
            && facts.success_zero
            && facts.error_one
            && facts.index_zero
            && facts.calendar_list_slug
            && facts.response_absent_or_null
    );
    assert_eq!(facts.item_error, "other");
    let s = jstr(&result);
    for secret in [
        "private-top-error",
        "private-log-id",
        "private_extra",
        "private-extra-value",
        "No active connected account found",
    ] {
        assert!(!s.contains(secret));
    }
    assert!(!jstr(&to_public(&result)).contains("privateProof"));
}

/// ts: action log metadata preserves exact routing and private attempted-ID diagnostics
#[tokio::test]
async fn action_log_metadata_preserves_exact_routing_and_private_attempted_id_diagnostics() {
    type MakeErr = fn(&str) -> String;
    let cases: [(MakeErr, &str, bool, &str, &str, bool); 10] = [
        (|_| "CONNECTED_ACCOUNT_NOT_FOUND".to_owned(), "exact_known", false, "none", "other", false),
        (
            |id| format!("Account '{id}' not found for toolkit 'googlecalendar'. Available accounts: []"),
            "account_not_found",
            true,
            "empty",
            "account",
            true,
        ),
        (
            |id| format!("Connected account \"{id}\" does not exist"),
            "connected_account_not_found",
            true,
            "none",
            "connected_account",
            false,
        ),
        (|id| format!("Unknown account {id}"), "unknown_account", true, "none", "unknown_account", false),
        (
            |id| {
                format!(
                    "No account found with id '{id}' for toolkit googlecalendar. Available accounts: ['private-other-account']"
                )
            },
            "no_account_found",
            true,
            "bracketed",
            "no_account_found",
            true,
        ),
        (|id| format!("Invalid account {id}"), "invalid_account", true, "none", "invalid_account", false),
        (|id| format!("Account {id}suffix not found"), "other", false, "none", "account", false),
        (|_| "Account ca_wrongaccount not found".to_owned(), "other", false, "none", "account", false),
        (|id| format!("Account {id} not found; permission denied"), "other", true, "none", "account", false),
        (|id| format!("Account {id} not found for toolkit gmail"), "other", true, "none", "account", false),
    ];
    for (make_error, grammar, mentions_attempt, available_accounts, prefix, toolkit_mention) in cases {
        let mut f = fixture();
        f.metadata.lock().unwrap()[2].output_schema = None;
        let rd = f.reads.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let rd = rd.clone();
            Box::pin(async move {
                rd.lock().unwrap().push(read.clone());
                if read_account_id(&read) == ACTUAL_ACCOUNT {
                    return Ok(default_read_calendar(&read));
                }
                let err_msg = make_error(read_account_id(&read));
                let mut action = synthetic_calendar_executor(&read, Value::Null, Some(&err_msg));
                let obj = action.as_object_mut().unwrap();
                obj.insert("successful", Value::Bool(false));
                obj.insert("error", Value::from("Failed"));
                obj.insert("log_id", Value::from("private-log-value"));
                Ok(json!({ "isError": true, "structuredContent": action }))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        let accepted =
            grammar == "exact_known" || (grammar == "connected_account_not_found" && available_accounts == "none");
        assert_eq!(result.code, if accepted { "verified" } else { "invalid_account_unverified" }, "{grammar}");
        assert_eq!(result.private_proof.invalid_account_rejected, accepted);
        let facts = &result.private_proof.negative.as_ref().unwrap().error_grammar;
        assert_eq!(facts.grammar, grammar);
        assert_eq!(facts.attempted_account_mention, mentions_attempt);
        assert_eq!(facts.available_accounts, available_accounts);
        assert_eq!(facts.prefix, prefix);
        assert_eq!(facts.curated_toolkit_mention, toolkit_mention);
        assert_eq!(f.reads.lock().unwrap().len(), if accepted { 4 } else { 1 });
        let s = jstr(&result);
        let attempted = read_account_id(&f.reads.lock().unwrap()[0]).to_owned();
        for secret in [attempted.as_str(), "private-log-value", "private-other-account", "ca_wrongaccount"] {
            assert!(!s.contains(secret));
        }
    }
}

/// ts: only complete explicit account-not-found templates naming this attempt authorize the negative oracle
#[tokio::test]
async fn only_complete_explicit_account_not_found_templates_naming_this_attempt_authorize_the_negative_oracle() {
    let makers: [fn(&str) -> String; 8] = [
        |id| format!("Account '{id}' not found"),
        |id| format!("Connected account \"{id}\" does not exist."),
        |id| format!("No account found for id: {id}"),
        |id| format!("No active account found with ID '{id}'."),
        |id| format!("No connected account found for identifier: \"{id}\" for toolkit 'googlecalendar'."),
        |id| format!("No active connected account found with alias: '{id}'"),
        |id| format!("No connected account found for '{id}'."),
        |id| format!("No account with id {id}"),
    ];
    for make_error in makers {
        let mut f = fixture();
        let rd = f.reads.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let rd = rd.clone();
            Box::pin(async move {
                rd.lock().unwrap().push(read.clone());
                if read_account_id(&read) == ACTUAL_ACCOUNT {
                    return Ok(default_read_calendar(&read));
                }
                let err_msg = make_error(read_account_id(&read));
                let mut action = synthetic_calendar_executor(&read, Value::Null, Some(&err_msg));
                action.as_object_mut().unwrap().insert("successful", Value::Bool(false));
                action.as_object_mut().unwrap().insert("error", Value::from("Failed"));
                Ok(json!({ "isError": true, "structuredContent": action }))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, "verified");
        assert!(result.private_proof.invalid_account_rejected);
        assert_eq!(result.private_proof.negative.as_ref().unwrap().result.error_category, "attempt_bound_not_found");
        assert_eq!(f.reads.lock().unwrap().len(), 4);
        assert!(!result.available);
        assert!(!jstr(&result).contains(read_account_id(&f.reads.lock().unwrap()[0])));
    }
}

/// ts: closed selector terminology and backtick quoting can prove only this exact attempted account
#[tokio::test]
async fn closed_selector_terminology_and_backtick_quoting_can_prove_only_this_exact_attempted_account() {
    let makers: [fn(&str) -> String; 7] = [
        |id| format!("No connected account found matching alias or id: `{id}`"),
        |id| format!("No account found with ID or alias '{id}'."),
        |id| format!("No active account found for alias/id: {id}"),
        |id| format!("No connected account found for id/alias: \"{id}\""),
        |id| format!("No active connected account found matching account {id}"),
        |id| format!("No connected account found with selector: `{id}` for toolkit googlecalendar."),
        |id| format!("No connected account found matching account selector: '{id}'"),
    ];
    for make_error in makers {
        let mut f = fixture();
        let rd = f.reads.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let rd = rd.clone();
            Box::pin(async move {
                rd.lock().unwrap().push(read.clone());
                if read_account_id(&read) == ACTUAL_ACCOUNT {
                    return Ok(default_read_calendar(&read));
                }
                let err_msg = make_error(read_account_id(&read));
                Ok(synthetic_calendar_executor(&read, Value::Null, Some(&err_msg)))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, "verified");
        assert!(result.private_proof.invalid_account_rejected);
        assert_eq!(f.reads.lock().unwrap().len(), 4);
        assert!(!jstr(&result).contains(read_account_id(&f.reads.lock().unwrap()[0])));
    }
}

/// ts: unmatched no-account replies expose only fixed structure categories and never accept foreign data or suffixes
#[tokio::test]
async fn unmatched_no_account_replies_expose_only_fixed_structure_categories_and_never_accept_foreign_data_or_suffixes()
{
    let mut f = fixture();
    let rd = f.reads.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let err_msg = format!(
                "No active connected account found matching account selector: `{}`. Permission denied",
                read_account_id(&read)
            );
            Ok(synthetic_calendar_executor(&read, Value::Null, Some(&err_msg)))
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "invalid_account_unverified");
    assert_eq!(f.reads.lock().unwrap().len(), 1);
    assert_eq!(
        aiden_json::to_value(result.private_proof.negative.as_ref().unwrap().error_grammar.structure.as_ref().unwrap())
            .unwrap(),
        json!({ "adjective": "active_connected", "relation": "matching", "selector": "account_selector", "quote": "backtick", "trailing": "permission" })
    );
    assert!(!jstr(&result).contains(read_account_id(&f.reads.lock().unwrap()[0])));

    let mut unknown = fixture();
    let rd2 = unknown.reads.clone();
    unknown.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd2 = rd2.clone();
        Box::pin(async move {
            rd2.lock().unwrap().push(read.clone());
            let err_msg = format!(
                "No connected account found using private-selector \"{}\"; private-tail",
                read_account_id(&read)
            );
            Ok(synthetic_calendar_executor(&read, Value::Null, Some(&err_msg)))
        })
    }));
    let unknown_result = check_composio_calendar_read(&unknown.port, options()).await;
    assert_eq!(unknown_result.code, "invalid_account_unverified");
    assert_eq!(unknown.reads.lock().unwrap().len(), 1);
    assert_eq!(
        aiden_json::to_value(
            unknown_result.private_proof.negative.as_ref().unwrap().error_grammar.structure.as_ref().unwrap()
        )
        .unwrap(),
        json!({ "adjective": "connected", "relation": "other", "selector": "other", "quote": "double", "trailing": "other" })
    );
    let us = jstr(&unknown_result);
    assert!(!us.contains("private-selector"));
    assert!(!us.contains("private-tail"));

    let bad_makers: [fn(&str) -> String; 4] = [
        |_| "No connected account found matching alias/id: `ca_otheraccount`".to_owned(),
        |id| format!("No connected account found matching alias/id: `{id}` but it exists"),
        |id| format!("No connected account found matching alias/id: `{id}`\n"),
        |id| format!("No connected account found matching alias/id: `{id}`. Available accounts: []"),
    ];
    for make_error in bad_makers {
        let mut fv = fixture();
        let rd3 = fv.reads.clone();
        fv.port.read_calendar = Some(Arc::new(move |read, _| {
            let rd3 = rd3.clone();
            Box::pin(async move {
                rd3.lock().unwrap().push(read.clone());
                let err_msg = make_error(read_account_id(&read));
                Ok(synthetic_calendar_executor(&read, Value::Null, Some(&err_msg)))
            })
        }));
        let refused = check_composio_calendar_read(&fv.port, options()).await;
        assert_eq!(refused.code, "invalid_account_unverified");
        assert!(!refused.private_proof.invalid_account_rejected);
        assert_eq!(fv.reads.lock().unwrap().len(), 1);
    }

    let mut foreign = fixture();
    let rd4 = foreign.reads.clone();
    foreign.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd4 = rd4.clone();
        Box::pin(async move {
            rd4.lock().unwrap().push(read.clone());
            let err_msg = format!("No connected account found matching alias/id: `{}`", read_account_id(&read));
            let mut reply = synthetic_calendar_executor(&read, Value::Null, Some(&err_msg));
            reply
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
                .insert("response", json!({ "items": [{ "id": "private-foreign-data" }] }));
            Ok(reply)
        })
    }));
    let refused = check_composio_calendar_read(&foreign.port, options()).await;
    assert_eq!(refused.code, "unsupported_contract");
    assert!(!refused.private_proof.invalid_account_rejected);
    assert_eq!(foreign.reads.lock().unwrap().len(), 1);
    assert!(!jstr(&refused).contains("private-foreign-data"));
}

/// ts: wrong identities, auth, negation, generic errors, extra text and default data never prove account rejection
#[tokio::test]
async fn wrong_identities_auth_negation_generic_errors_extra_text_and_default_data_never_prove_account_rejection() {
    let makers: [fn(&str) -> String; 14] = [
        |_| "No active connected account found with ID ca_differentaccount".to_owned(),
        |id| format!("No active connected account found with ID {id}suffix"),
        |id| format!("No active connected account found with ID {id}. Permission denied"),
        |id| format!("Permission denied for account {id}"),
        |id| format!("Invalid account {id}"),
        |id| format!("Unknown account {id}"),
        |id| format!("Account {id} not found is false"),
        |id| format!("No active connected account found with ID {id} for toolkit gmail"),
        |id| format!("No active connected account found with ID {id}\n"),
        |id| format!("No active connected account found with ID {id}\u{0000}"),
        |id| format!("No active connected account found with ID {id}. Available accounts: []"),
        |id| format!("No active connected account found with ID {id}; use the default"),
        |id| format!(" No active connected account found with ID {id}"),
        |id| format!("No active connected account found with ID {id}.."),
    ];
    for make_error in makers {
        let mut f = fixture();
        let rd = f.reads.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let rd = rd.clone();
            Box::pin(async move {
                rd.lock().unwrap().push(read.clone());
                let err_msg = make_error(read_account_id(&read));
                Ok(synthetic_calendar_executor(&read, Value::Null, Some(&err_msg)))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, "invalid_account_unverified");
        assert!(!result.private_proof.invalid_account_rejected);
        assert_eq!(f.reads.lock().unwrap().len(), 1);
        assert!(!jstr(&result).contains(read_account_id(&f.reads.lock().unwrap()[0])));
        if make_error("token").starts_with("No active connected") {
            assert_eq!(result.private_proof.negative.as_ref().unwrap().error_grammar.prefix, "no_account_found");
        }
    }

    let mut f = fixture();
    let rd = f.reads.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            let err_msg = format!("No connected account found for id: {}", read_account_id(&read));
            let mut reply = synthetic_calendar_executor(&read, Value::Null, Some(&err_msg));
            reply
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
                .insert("response", json!({ "items": [{ "id": "private-default-data" }] }));
            Ok(reply)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "unsupported_contract");
    assert!(!result.private_proof.invalid_account_rejected);
    assert_eq!(f.reads.lock().unwrap().len(), 1);
    assert!(!jstr(&result).contains("private-default-data"));
}

/// ts: multiple or missing ACTIVE accounts perform no executor read and never choose a default
#[tokio::test]
async fn multiple_or_missing_active_accounts_perform_no_executor_read_and_never_choose_a_default() {
    for ids in [vec![], vec![ACTUAL_ACCOUNT, "ca_another_account"]] {
        let f = fixture();
        *f.search.lock().unwrap() = synthetic_calendar_search(&ids);
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, if ids.is_empty() { "no_active_account" } else { "needs_account_selection" });
        assert!(f.reads.lock().unwrap().is_empty());
        assert!(!result.private_proof.calls.invalid_account);
    }
}

/// ts: invalid-account fallback, generic failure and payload beside an account error remain unverified
#[tokio::test]
async fn invalid_account_fallback_generic_failure_and_payload_beside_an_account_error_remain_unverified() {
    type MakeReply = fn(&ComposioCalendarRead) -> Value;
    let cases: [(MakeReply, &str); 4] = [
        (
            |read| synthetic_calendar_executor(read, json!({ "items": [{ "id": "leaked-default-calendar" }] }), None),
            "invalid_account_unverified",
        ),
        (
            |read| synthetic_calendar_executor(read, Value::Null, Some("provider temporarily unavailable")),
            "invalid_account_unverified",
        ),
        (
            |read| {
                let mut v = synthetic_calendar_executor(read, Value::Null, Some("CONNECTED_ACCOUNT_NOT_FOUND"));
                v.as_object_mut()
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
                    .insert("response", json!({ "items": [{ "id": "unexpected data" }] }));
                v
            },
            "unsupported_contract",
        ),
        (
            |read| {
                let mut v = synthetic_calendar_executor(read, Value::Null, Some("CONNECTED_ACCOUNT_NOT_FOUND"));
                v.as_object_mut()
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
                    .insert("index", json!(1));
                v
            },
            "unsupported_contract",
        ),
    ];
    for (make_reply, expected_code) in cases {
        let mut f = fixture();
        let calls = Arc::new(Mutex::new(0usize));
        let c = calls.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let c = c.clone();
            Box::pin(async move {
                *c.lock().unwrap() += 1;
                Ok(make_reply(&read))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, expected_code);
        assert!(!result.private_proof.invalid_account_rejected);
        assert_eq!(*calls.lock().unwrap(), 1);
    }
}

/// ts: local argument rejection is not a successful negative routing test
#[tokio::test]
async fn local_argument_rejection_is_not_a_successful_negative_routing_test() {
    let f = fixture();
    f.metadata.lock().unwrap()[2]
        .input_schema
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("properties")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("tools")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("items")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("properties")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("account", json!({ "type": "string", "enum": [ACTUAL_ACCOUNT] }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "unsupported_contract");
    assert!(!result.private_proof.calls.invalid_account);
    assert!(f.reads.lock().unwrap().is_empty());
}

/// ts: missing GET schema or missing host-owned read method stops before app-data reads
#[tokio::test]
async fn missing_get_schema_or_missing_host_owned_read_method_stops_before_app_data_reads() {
    let incomplete = fixture();
    incomplete
        .schemas
        .lock()
        .unwrap()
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
        .remove("GOOGLECALENDAR_EVENTS_GET");
    assert_eq!(check_composio_calendar_read(&incomplete.port, options()).await.code, "unsupported_contract");
    assert!(incomplete.reads.lock().unwrap().is_empty());

    let mut unavailable = fixture();
    unavailable.port.read_calendar = None;
    assert_eq!(check_composio_calendar_read(&unavailable.port, options()).await.code, "unsupported_contract");
    assert!(unavailable.reads.lock().unwrap().is_empty());
}

/// ts: revocation during metadata stops schemas and all app-data reads
#[tokio::test]
async fn revocation_during_metadata_stops_schemas_and_all_app_data_reads() {
    let mut f = fixture();
    let active = Arc::new(Mutex::new(true));
    let act_call = active.clone();
    let se = f.search.clone();
    f.port.call = Arc::new(move |_, _| {
        let act_call = act_call.clone();
        let se = se.clone();
        Box::pin(async move {
            *act_call.lock().unwrap() = false;
            Ok(se.lock().unwrap().clone())
        })
    });
    let act_cur = active.clone();
    let mut opts = options();
    opts.current = Arc::new(move || {
        let act_cur = act_cur.clone();
        Box::pin(
            async move { if !*act_cur.lock().unwrap() { Err("secret revocation details".to_owned()) } else { Ok(()) } },
        )
    });
    let result = check_composio_calendar_read(&f.port, opts).await;
    assert_eq!(result.code, "access_changed");
    assert!(!result.private_proof.calls.schemas);
    assert!(f.reads.lock().unwrap().is_empty());
    assert!(!jstr(&result).contains("secret revocation"));
}

/// ts: a cancelled noncooperative admission returns promptly and never later lists or executes
#[tokio::test]
async fn a_cancelled_noncooperative_admission_returns_promptly_and_never_later_lists_or_executes() {
    let mut f = fixture();
    let release = Arc::new(tokio::sync::Notify::new());
    let lists = Arc::new(Mutex::new(0usize));
    let l = lists.clone();
    let m = f.metadata.clone();
    f.port.list = Arc::new(move || {
        let l = l.clone();
        let m = m.clone();
        Box::pin(async move {
            *l.lock().unwrap() += 1;
            Ok(m.lock().unwrap().clone())
        })
    });
    let rel = release.clone();
    let mut opts = options();
    opts.timeout_ms = Some(10);
    opts.current = Arc::new(move || {
        let rel = rel.clone();
        Box::pin(async move {
            rel.notified().await;
            Ok(())
        })
    });
    let result = check_composio_calendar_read(&f.port, opts).await;
    assert_eq!(result.code, "timed_out");
    assert_eq!(*lists.lock().unwrap(), 0);
    release.notify_waiters();
    tokio::task::yield_now().await;
    assert_eq!(*lists.lock().unwrap(), 0);
    assert!(f.reads.lock().unwrap().is_empty());
}

/// ts: read reply byte bounds and partial pagination never publish successful proof
#[tokio::test]
async fn read_reply_byte_bounds_and_partial_pagination_never_publish_successful_proof() {
    let mut f = fixture();
    f.port.read_calendar = Some(Arc::new(|read, _| {
        Box::pin(async move {
            if matches!(read, ComposioCalendarRead::ListEvents { .. }) {
                Ok(synthetic_calendar_executor(
                    &read,
                    json!({ "items": [], "unused": "\u{0001}".repeat(50_000) }),
                    None,
                ))
            } else {
                Ok(default_read_calendar(&read))
            }
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "limit_exceeded");
    assert_eq!(result.private_proof.stage, "events");
    assert!(!result.available);
}

/// ts: public projection derives fixed messages/status and cannot expose private proof
#[tokio::test]
async fn public_projection_derives_fixed_messages_status_and_cannot_expose_private_proof() {
    let result = check_composio_calendar_read(&fixture().port, options()).await;
    let projected = public_composio_calendar_read_check_result(&ComposioCalendarReadCheckPublicResult {
        available: false,
        checked_at: result.checked_at,
        status: result.status.clone(),
        code: result.code.clone(),
        message: "untrusted secret".to_owned(),
    });
    assert!(!jstr(&projected).contains("privateProof"));
    assert!(!projected.message.contains("untrusted"));
    assert!(!projected.available);
    assert_eq!(projected.message, "Calendar's exact-account read check passed.");

    let empty = public_composio_calendar_read_check_result(&ComposioCalendarReadCheckPublicResult {
        available: false,
        checked_at: 0,
        status: "unavailable".to_owned(),
        code: "get_proof_incomplete".to_owned(),
        message: String::new(),
    });
    assert_eq!(
        empty.message,
        "The Calendar read check could not finish because no eligible timed event was available in the next 24 hours."
    );

    let malformed = public_composio_calendar_read_check_result(&ComposioCalendarReadCheckPublicResult {
        available: false,
        checked_at: -1,
        status: "verified".to_owned(),
        code: "invented".to_owned(),
        message: String::new(),
    });
    assert_eq!(malformed.checked_at, 0);
    assert_eq!(malformed.code, "inspection_failed");
    assert_eq!(malformed.status, "unavailable");
    assert_eq!(malformed.message, "Calendar's exact-account reads could not be verified.");
}

/// ts: explicit null response permits negative proof but an app-data object never does
#[tokio::test]
async fn explicit_null_response_permits_negative_proof_but_an_app_data_object_never_does() {
    let mut f = fixture();
    f.port.read_calendar = Some(Arc::new(|read, _| {
        Box::pin(async move {
            let mut response = default_read_calendar(&read);
            if read_account_id(&read) != ACTUAL_ACCOUNT {
                let data = response.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
                data.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                    .as_object_mut()
                    .unwrap()
                    .insert("response", Value::Null);
                data.insert("remote_file_info", Value::Null);
            }
            Ok(response)
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "verified");
    assert_eq!(result.private_proof.negative.as_ref().unwrap().result.response, "null");
    assert_eq!(result.private_proof.negative.as_ref().unwrap().blocked_field, "none");

    let mut offloaded = fixture();
    offloaded.port.read_calendar = Some(Arc::new(|read, _| {
        Box::pin(async move {
            let mut reply = synthetic_calendar_executor(&read, Value::Null, Some("Connected account not found"));
            reply
                .as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("remote_file_info", json!({ "path": "/private/app-data" }));
            Ok(reply)
        })
    }));
    let refused = check_composio_calendar_read(&offloaded.port, options()).await;
    assert_eq!(refused.code, "unsupported_contract");
    assert_eq!(refused.private_proof.contract_failure.as_ref().unwrap().field.as_deref(), Some("executor_output"));
}

/// ts: failure diagnostics retain only capped shape/classification and output compatibility facts
#[tokio::test]
async fn failure_diagnostics_retain_only_capped_shape_classification_and_output_compatibility_facts() {
    let mut f = fixture();
    f.port.read_calendar = Some(Arc::new(|read, _| {
        Box::pin(async move {
            Ok(synthetic_calendar_executor(
                &read,
                Value::Null,
                Some("Account ca_private_secret was not found; owner private@example.test"),
            ))
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "invalid_account_unverified");
    assert_eq!(result.private_proof.negative.as_ref().unwrap().result.error_category, "account_not_found_text");
    let s = jstr(&result);
    for secret in ["ca_private_secret", "private@example.test", "not found;"] {
        assert!(!s.contains(secret));
    }

    let unsupported = fixture();
    unsupported
        .schemas
        .lock()
        .unwrap()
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
        .get_mut("GOOGLECALENDAR_EVENTS_GET")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("output_schema")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("nullable", Value::Bool(true));
    let refusal = check_composio_calendar_read(&unsupported.port, options()).await;
    assert_eq!(refusal.code, "unsupported_contract");
    let cf = refusal.private_proof.contract_failure.as_ref().unwrap();
    assert_eq!(cf.stage, "read_response");
    assert_eq!(cf.facts.as_ref().unwrap().keyword, "nullable");
    assert!(unsupported.reads.lock().unwrap().is_empty());
}

/// ts: empty one-day window is incomplete GET proof and sends no fabricated lookup
#[tokio::test]
async fn empty_one_day_window_is_incomplete_get_proof_and_sends_no_fabricated_lookup() {
    let mut f = fixture();
    let rd = f.reads.clone();
    f.port.read_calendar = Some(Arc::new(move |read, _| {
        let rd = rd.clone();
        Box::pin(async move {
            rd.lock().unwrap().push(read.clone());
            if matches!(read, ComposioCalendarRead::ListEvents { .. }) {
                Ok(synthetic_calendar_executor(&read, json!({ "items": [] }), None))
            } else {
                Ok(default_read_calendar(&read))
            }
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "get_proof_incomplete");
    assert_eq!(result.status, "unavailable");
    assert!(!result.available);
    assert_eq!(result.private_proof.stage, "event_get");
    assert!(!result.private_proof.calls.get);
    assert_eq!(result.private_proof.counts.gets, 0);
    assert!(!f.reads.lock().unwrap().iter().any(|r| matches!(r, ComposioCalendarRead::GetEvent { .. })));
}

/// ts: GET must match the actually observed event and recurring occurrence
#[tokio::test]
async fn get_must_match_the_actually_observed_event_and_recurring_occurrence() {
    let mut diff1 = observed_event();
    diff1.as_object_mut().unwrap().insert("id", json!("different-event"));
    let mut diff2 = observed_event();
    diff2.as_object_mut().unwrap().insert("originalStartTime", json!({ "dateTime": "2026-11-04T19:00:00Z" }));
    let mut diff3 = observed_event();
    diff3.as_object_mut().unwrap().insert("start", json!({ "dateTime": "2026-02-30T18:00:00Z" }));
    for different in [diff1, diff2, diff3] {
        let mut f = fixture();
        let gets = Arc::new(Mutex::new(0usize));
        let g = gets.clone();
        let diff = different.clone();
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            let g = g.clone();
            let diff = diff.clone();
            Box::pin(async move {
                if matches!(read, ComposioCalendarRead::GetEvent { .. }) {
                    *g.lock().unwrap() += 1;
                    return Ok(synthetic_calendar_executor(&read, diff, None));
                }
                Ok(default_read_calendar(&read))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, "invalid_response");
        assert_eq!(result.private_proof.stage, "event_get");
        assert_eq!(result.private_proof.counts.gets, 0);
        assert_eq!(*gets.lock().unwrap(), 1);
    }
}

/// ts: stale or partial GET cannot complete proof after successful window reads
#[tokio::test]
async fn stale_or_partial_get_cannot_complete_proof_after_successful_window_reads() {
    let mut partial = fixture();
    partial.port.read_calendar = Some(Arc::new(|read, _| {
        Box::pin(async move {
            if matches!(read, ComposioCalendarRead::GetEvent { .. }) {
                let mut ev = observed_event();
                ev.as_object_mut().unwrap().insert("nextPageToken", json!("partial GET"));
                Ok(synthetic_calendar_executor(&read, ev, None))
            } else {
                Ok(default_read_calendar(&read))
            }
        })
    }));
    let refused = check_composio_calendar_read(&partial.port, options()).await;
    assert_ne!(refused.code, "verified");
    assert_eq!(refused.private_proof.counts.gets, 0);

    let mut stale = fixture();
    let active = Arc::new(Mutex::new(true));
    let act_r = active.clone();
    stale.port.read_calendar = Some(Arc::new(move |read, _| {
        let act_r = act_r.clone();
        Box::pin(async move {
            let response = default_read_calendar(&read);
            if matches!(read, ComposioCalendarRead::GetEvent { .. }) {
                *act_r.lock().unwrap() = false;
            }
            Ok(response)
        })
    }));
    let act_c = active.clone();
    let mut opts = options();
    opts.current = Arc::new(move || {
        let act_c = act_c.clone();
        Box::pin(async move { if !*act_c.lock().unwrap() { Err("revoked during GET".to_owned()) } else { Ok(()) } })
    });
    let invalidated = check_composio_calendar_read(&stale.port, opts).await;
    assert_eq!(invalidated.code, "access_changed");
    assert_eq!(invalidated.private_proof.counts.gets, 0);
    assert!(invalidated.private_proof.calls.get);
}

/// ts: unsafe or malformed declared executor output refuses before raw executor I/O
#[tokio::test]
async fn unsafe_or_malformed_declared_executor_output_refuses_before_raw_executor_io() {
    for invalid_output in [
        Value::Null,
        json!({}),
        json!([]),
        json!({ "type": "object", "properties": { "data": { "type": "string", "pattern": "(a+)+$" } } }),
        json!({ "type": "object", "properties": { "data": { "$ref": "https://example.test/output" } } }),
    ] {
        let f = fixture();
        f.metadata.lock().unwrap()[2].output_schema = Some(invalid_output);
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, "unsupported_contract");
        assert!(f.reads.lock().unwrap().is_empty());
        assert!(!result.private_proof.calls.invalid_account);
    }
}

/// ts: an omitted output declaration permits host-contract proof without inventing server schema evidence
#[tokio::test]
async fn an_omitted_output_declaration_permits_host_contract_proof_without_inventing_server_schema_evidence() {
    let f = fixture();
    f.metadata.lock().unwrap()[2].output_schema = None;
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "verified");
    assert!(!result.available);
    assert_eq!(result.private_proof.executor_output_source.as_deref(), Some("host_contract"));
    assert!(result.private_proof.invalid_account_rejected);
    assert_eq!(result.private_proof.counts.gets, 1);
    assert_eq!(f.reads.lock().unwrap().len(), 4);
}

/// ts: absent output declaration cannot accept contradictory counts or payload on failed routing
#[tokio::test]
async fn absent_output_declaration_cannot_accept_contradictory_counts_or_payload_on_failed_routing() {
    for with_payload in [false, true] {
        let mut f = fixture();
        f.metadata.lock().unwrap()[2].output_schema = None;
        f.port.read_calendar = Some(Arc::new(move |read, _| {
            Box::pin(async move {
                let mut reply = synthetic_calendar_executor(&read, Value::Null, Some("Connected account not found"));
                let data = reply.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
                if with_payload {
                    data.get_mut("results").unwrap().as_array_mut().unwrap()[0]
                        .as_object_mut()
                        .unwrap()
                        .insert("response", json!({ "items": [] }));
                } else {
                    data.insert("success_count", json!(1));
                }
                Ok(reply)
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, "unsupported_contract");
        assert_eq!(result.private_proof.executor_output_source.as_deref(), Some("host_contract"));
        assert_eq!(result.private_proof.contract_failure.as_ref().unwrap().field.as_deref(), Some("executor_output"));
        assert!(!result.private_proof.invalid_account_rejected);
    }
}

/// ts: private checker diagnostics preserve exact known compilation refusal without enabling any read
#[tokio::test]
async fn private_checker_diagnostics_preserve_exact_known_compilation_refusal_without_enabling_any_read() {
    let f = fixture();
    f.schemas
        .lock()
        .unwrap()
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
        .get_mut("GOOGLECALENDAR_EVENTS_LIST")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("output_schema")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "definitions",
            json!({ "private_type": { "type": "string", "$id": "https://example.test/private-schema-text" } }),
        );
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "unsupported_contract");
    let facts = result.private_proof.contract_failure.as_ref().unwrap().facts.as_ref().unwrap();
    assert_eq!(facts.rejection_reason.as_deref(), Some("unsupported_keyword"));
    assert_eq!(facts.keyword, "$id");
    assert_eq!(facts.operation.as_deref(), Some("listEvents"));
    assert_eq!(facts.direction.as_deref(), Some("output"));
    assert!(f.reads.lock().unwrap().is_empty());
    assert!(!result.private_proof.calls.invalid_account);
    let s = jstr(&result);
    for secret in ["private_type", "private schema text", "instancePath", "schemaPath"] {
        assert!(!s.contains(secret));
    }
}

/// ts: local-reference failure proof contains no target names, pointers, fragments or schema values
#[tokio::test]
async fn local_reference_failure_proof_contains_no_target_names_pointers_fragments_or_schema_values() {
    let f = fixture();
    f.schemas
        .lock()
        .unwrap()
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
        .get_mut("GOOGLECALENDAR_EVENTS_LIST")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "output_schema",
            json!({
                "type": "object",
                "properties": { "items": { "$ref": "#/$defs/private_missing_target" } },
                "$defs": { "private_other_target": { "type": "string", "description": "private schema prose" } }
            }),
        );
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(result.code, "unsupported_contract");
    let facts = result.private_proof.contract_failure.as_ref().unwrap().facts.as_ref().unwrap();
    assert_eq!(facts.reference_failure.as_deref(), Some("missing_target"));
    assert_eq!(facts.operation.as_deref(), Some("listEvents"));
    assert_eq!(facts.keyword, "$ref");
    assert!(f.reads.lock().unwrap().is_empty());
    assert!(!result.private_proof.calls.invalid_account);
    let s = jstr(&result);
    for secret in ["private_missing_target", "private_other_target", "#/$defs/", "private schema prose"] {
        assert!(!s.contains(secret));
    }
}

/// ts: thrown RPC failures retain only closed numeric-code and text categories, never negative routing proof
#[tokio::test]
async fn thrown_rpc_failures_retain_only_closed_numeric_code_and_text_categories_never_negative_routing_proof() {
    for (code, category) in [
        (-32700i64, "parse_error"),
        (-32600, "invalid_request"),
        (-32601, "method_not_found"),
        (-32602, "invalid_params"),
        (-32603, "internal_error"),
        (-32033, "server_error"),
        (987_654_321, "other_integer"),
    ] {
        let mut f = fixture();
        let marker = "private-rpc-account-calendar-credential";
        f.port.read_calendar = Some(Arc::new(move |_, _| {
            Box::pin(
                async move { Err(CalendarCallError::mcp_with_data(code, format!("Invalid arguments for {marker}"))) },
            )
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.code, "invalid_response");
        let rf = result.private_proof.read_failure.as_ref().unwrap();
        assert_eq!(rf.stage, "send");
        assert_eq!(
            aiden_json::to_value(&rf.error).unwrap(),
            json!({ "category": "rpc", "rpcCode": category, "rpcErrorDataPresent": true, "textCategory": "invalid_arguments" })
        );
        assert!(!result.private_proof.invalid_account_rejected);
        assert_eq!(result.private_proof.calls.calendars, 0);
        assert_eq!(result.private_proof.calls.events, 0);
        assert!(!result.private_proof.calls.get);
        let s = jstr(&result);
        assert!(!s.contains(marker));
        assert!(!s.contains(&code.to_string()));
        assert!(!jstr(&to_public(&result)).contains("readFailure"));
    }
}

/// ts: an MCP text error is distinguished from RPC throws without retaining its content or accepting account failure
#[tokio::test]
async fn an_mcp_text_error_is_distinguished_from_rpc_throws_without_retaining_its_content_or_accepting_account_failure()
{
    for is_error in [Some(true), Some(false), None] {
        let mut f = fixture();
        let marker = "private-account-user-and-calendar";
        f.port.read_calendar = Some(Arc::new(move |_, _| {
            Box::pin(async move {
                let mut reply = Object::new();
                if let Some(flag) = is_error {
                    reply.insert("isError", Value::Bool(flag));
                }
                reply.insert("content", json!([{ "type": "text", "text": format!("Account {marker} not found") }]));
                Ok(Value::Object(reply))
            })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        let diagnostic = result.private_proof.read_failure.as_ref().unwrap();
        assert_eq!(diagnostic.stage, "validation");
        assert_eq!(diagnostic.validation.as_deref(), Some("calendar"));
        let reply = diagnostic.reply.as_ref().unwrap();
        let expected_is_error = match is_error {
            None => "missing",
            Some(true) => "true",
            Some(false) => "false",
        };
        assert_eq!(reply.is_error.as_deref(), Some(expected_is_error));
        assert_eq!(reply.content_count, Some(1));
        assert_eq!(reply.first_content.as_ref().unwrap().text_json, "invalid");
        assert_eq!(reply.error_text_category.as_deref(), Some("account_not_found"));
        assert_eq!(reply.action.as_ref().unwrap().successful, "missing");
        assert!(!result.private_proof.invalid_account_rejected);
        assert_eq!(result.private_proof.calls.calendars, 0);
        assert!(!result.private_proof.calls.get);
        let s = jstr(&result);
        assert!(!s.contains(marker));
        assert!(s.len() < 32 * 1024);
    }
}

/// ts: common account and connection failure wording changes diagnostics only, never routing acceptance
#[tokio::test]
async fn common_account_and_connection_failure_wording_changes_diagnostics_only_never_routing_acceptance() {
    for message in [
        "No active connected account found",
        "CONNECTED_ACCOUNT_NOT_FOUND",
        "Unknown connected_account",
        "No active connection exists",
    ] {
        let mut f = fixture();
        let msg = format!("{message} private-account-identity");
        f.port.read_calendar = Some(Arc::new(move |_, _| {
            let msg = msg.clone();
            Box::pin(async move { Err(CalendarCallError::mcp(-32000, msg)) })
        }));
        let result = check_composio_calendar_read(&f.port, options()).await;
        assert_eq!(result.private_proof.read_failure.as_ref().unwrap().error.text_category, "account_not_found");
        assert!(!result.private_proof.invalid_account_rejected);
        assert_eq!(result.private_proof.calls.calendars, 0);
        assert!(!result.private_proof.calls.get);
        let s = jstr(&result);
        assert!(!s.contains(message));
        assert!(!s.contains("private-account-identity"));
    }
}

/// ts: structured MCP errors expose known action/result types without retaining error data or unknown names
#[tokio::test]
async fn structured_mcp_errors_expose_known_action_result_types_without_retaining_error_data_or_unknown_names() {
    let mut f = fixture();
    let marker = "private-structured-account-event-and-unknown-field";
    f.port.read_calendar = Some(Arc::new(move |_, _| {
        Box::pin(async move {
            let mut resp = Object::new();
            resp.insert(marker, Value::from(marker));
            let mut data = Object::new();
            data.insert(
                "results",
                json!([{
                    "tool_slug": marker,
                    "index": 987_654_321,
                    "error": "Connected account not found",
                    "response": Value::Object(resp)
                }]),
            );
            data.insert(marker, Value::from(marker));
            Ok(json!({
                "isError": true,
                "content": [],
                "structuredContent": {
                    "successful": false,
                    "error": marker,
                    "data": Value::Object(data)
                }
            }))
        })
    }));
    let result = check_composio_calendar_read(&f.port, options()).await;
    let facts = result.private_proof.read_failure.as_ref().unwrap().reply.as_ref().unwrap();
    assert_eq!(facts.action_source.as_deref(), Some("structured"));
    assert_eq!(
        aiden_json::to_value(facts.action.as_ref().unwrap()).unwrap(),
        json!({ "successful": "boolean", "error": "string", "data": "object" })
    );
    assert_eq!(facts.data.as_ref().unwrap().results, "array");
    assert_eq!(
        aiden_json::to_value(facts.first_result.as_ref().unwrap()).unwrap(),
        json!({ "value": "object", "tool_slug": "string", "index": "number", "error": "string", "response": "object" })
    );
    assert!(!result.private_proof.invalid_account_rejected);
    assert_eq!(result.private_proof.calls.calendars, 0);
    let s = jstr(&result);
    assert!(!s.contains(marker));
    assert!(!s.contains("987654321"));
}

/// ts: cancellation during a noncooperative executor throw keeps the returned proof stable and prevents later reads
#[tokio::test]
async fn cancellation_during_a_noncooperative_executor_throw_keeps_the_returned_proof_stable_and_prevents_later_reads()
{
    let mut f = fixture();
    let controller = AbortSignal::new();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(Mutex::new(0usize));
    let ent = entered.clone();
    let rel = release.clone();
    let c = calls.clone();
    f.port.read_calendar = Some(Arc::new(move |_, _| {
        let ent = ent.clone();
        let rel = rel.clone();
        let c = c.clone();
        Box::pin(async move {
            *c.lock().unwrap() += 1;
            ent.notify_waiters();
            rel.notified().await;
            Err(CalendarCallError::mcp(-32000, "No account found: private-late-error"))
        })
    }));
    let mut opts = options();
    opts.signal = controller.clone();
    let port = f.port.clone();
    let pending = tokio::spawn(async move { check_composio_calendar_read(&port, opts).await });
    entered.notified().await;
    controller.abort("cancelled");
    let result = pending.await.unwrap();
    let frozen = jstr(&result);
    assert_eq!(result.code, "cancelled");
    assert!(!result.private_proof.invalid_account_rejected);
    assert_eq!(result.private_proof.calls.calendars, 0);
    assert!(!result.private_proof.calls.get);
    release.notify_waiters();
    tokio::task::yield_now().await;
    assert_eq!(*calls.lock().unwrap(), 1);
    assert_eq!(jstr(&result), frozen);
    assert!(!frozen.contains("private-late-error"));
}

/// ts: reply and error accessors never run while projecting failed Calendar reads
#[tokio::test]
async fn reply_and_error_accessors_never_run_while_projecting_failed_calendar_reads() {
    let mut f = fixture();
    f.port.read_calendar = Some(Arc::new(|_, _| Box::pin(async move { Err(CalendarCallError::mcp_invalid()) })));
    let result = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(
        aiden_json::to_value(&result.private_proof.read_failure.as_ref().unwrap().error).unwrap(),
        json!({ "category": "rpc", "rpcCode": "missing_or_invalid", "rpcErrorDataPresent": false, "textCategory": "missing" })
    );
    f.port.read_calendar =
        Some(Arc::new(|_, _| Box::pin(async move { Ok(json!({ "oversized": "x".repeat(300 * 1024) })) })));
    let invalid = check_composio_calendar_read(&f.port, options()).await;
    assert_eq!(invalid.code, "limit_exceeded");
    let reply = invalid.private_proof.read_failure.as_ref().unwrap().reply.as_ref().unwrap();
    assert!(!reply.bounded);
    assert_eq!(reply.value, "object");
}
