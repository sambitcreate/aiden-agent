//! port-of: main/services/bot-routine-events/connector-watch-imcp.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::connector_watch_imcp::{
    ConnectorWatchBaseline, ImcpWatchPort, ImcpWatchTool, ReadImcpWatchOptions, compare_imcp_watch,
    connector_watch_json, read_imcp_watch,
};
use aiden_bot_routine_events::util::AbortSignal;
use aiden_json::{Value, json};
use async_trait::async_trait;

const NOW: i64 = 1_793_718_000_000; // Date.parse("2026-11-03T15:00:00Z")

fn email() -> Value {
    json!({ "kind": "email", "mailbox": "V10:12", "account": "account-one" })
}

fn calendar() -> Value {
    json!({ "kind": "calendar", "calendar": "Work", "source": "iCloud", "lookAheadMinutes": 60, "timezone": "America/New_York" })
}

fn list(items: Vec<Value>) -> Value {
    json!({ "@context": "https://schema.org", "@type": "ItemList", "itemListElement": items })
}

fn mailboxes() -> Value {
    list(vec![json!({
        "@id": "V10:12", "name": "Inbox", "url": "imap://invalid.example/Inbox",
        "account": { "@id": "account-one", "email": "person@example.test" }
    })])
}

fn mail(id: &str, overrides: Value) -> Value {
    let mut base = json!({
        "@id": id, "mailbox": "V10:12", "subject": "Project update",
        "sender": { "email": "sender@example.test" },
        "dateReceived": "2026-11-03T14:45:00Z", "isRead": false
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), overrides.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

fn page(items: Vec<Value>, next_cursor: Option<&str>) -> Value {
    let mut object = list(items);
    let map = object.as_object_mut().unwrap();
    map.insert("nextCursor", next_cursor.map(|c| Value::from(c.to_owned())).unwrap_or(Value::Null));
    map.insert(
        "localIndex",
        json!({ "indexedMessageCount": 900, "syncStatus": "unknown", "description": "Synthetic local index" }),
    );
    object
}

fn event(id: &str, start: Option<&str>, overrides: Value) -> Value {
    let mut base = json!({
        "@id": id, "calendar": "Work", "name": "Planning",
        "startDate": start.unwrap_or("2026-11-03T15:30:00Z"),
        "endDate": "2026-11-03T16:00:00Z"
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), overrides.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

fn graph(items: Vec<Value>) -> Value {
    json!({ "@context": "https://schema.org", "@graph": items })
}

fn calendars() -> Value {
    json!([{ "title": "Work", "source": "iCloud", "color": "blue", "isEditable": true, "isSubscribed": false }])
}

fn envelope(value: &Value) -> Value {
    json!({ "content": [{ "type": "text", "text": aiden_json::to_string(value) }], "isError": false })
}

#[derive(Clone, Debug, PartialEq)]
struct Call {
    tool: ImcpWatchTool,
    args: Value,
}

struct TestPort {
    calls: Arc<Mutex<Vec<Call>>>,
    checks: Arc<Mutex<Vec<ImcpWatchTool>>>,
    respond: Box<dyn Fn(ImcpWatchTool, Value) -> Result<Value, String> + Send + Sync>,
    authorize: Option<Arc<dyn Fn(ImcpWatchTool) -> Result<(), String> + Send + Sync>>,
}

#[async_trait]
impl ImcpWatchPort for TestPort {
    async fn assert_eligible(&self, tool: ImcpWatchTool, _signal: &AbortSignal) -> Result<(), String> {
        self.checks.lock().unwrap().push(tool);
        if let Some(authorize) = &self.authorize {
            authorize(tool)?;
        }
        Ok(())
    }
    async fn call(&self, tool: ImcpWatchTool, args: Value, _signal: &AbortSignal) -> Result<Value, String> {
        self.calls.lock().unwrap().push(Call { tool, args: args.clone() });
        (self.respond)(tool, args)
    }
}

fn port_for(
    respond: impl Fn(ImcpWatchTool, Value) -> Result<Value, String> + Send + Sync + 'static,
    authorize: Option<Arc<dyn Fn(ImcpWatchTool) -> Result<(), String> + Send + Sync>>,
) -> (TestPort, Arc<Mutex<Vec<Call>>>, Arc<Mutex<Vec<ImcpWatchTool>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let checks = Arc::new(Mutex::new(Vec::new()));
    (TestPort { calls: calls.clone(), checks: checks.clone(), respond: Box::new(respond), authorize }, calls, checks)
}

fn email_port(pages: Vec<Value>) -> (TestPort, Arc<Mutex<Vec<Call>>>) {
    let pages = Arc::new(Mutex::new(pages));
    let (port, calls, _) = port_for(
        move |tool, _args| {
            if tool == ImcpWatchTool::MailMailboxesList { Ok(mailboxes()) } else { Ok(pages.lock().unwrap().remove(0)) }
        },
        None,
    );
    (port, calls)
}

fn calendar_port(events: Vec<Value>, account_list: Value) -> (TestPort, Arc<Mutex<Vec<Call>>>) {
    let (port, calls, _) = port_for(
        move |tool, _args| {
            if tool == ImcpWatchTool::CalendarsList { Ok(account_list.clone()) } else { Ok(graph(events.clone())) }
        },
        None,
    );
    (port, calls)
}

fn options() -> ReadImcpWatchOptions {
    ReadImcpWatchOptions::default()
}

async fn read(
    config: &Value,
    port: &TestPort,
) -> Result<Vec<aiden_schedule::connector_trigger::ConnectorWatchItem>, String> {
    read_imcp_watch(config, port, NOW, &AbortSignal::new(), &options()).await
}

async fn representation_case(representation: &'static str) {
    let wrap = move |value: Value| match representation {
        "raw" => value,
        "text" => envelope(&value),
        _ => json!({ "structuredContent": value }),
    };
    let (port, _calls, checks) = port_for(
        move |tool, _| {
            let value = if tool == ImcpWatchTool::MailMailboxesList {
                mailboxes()
            } else {
                page(vec![mail("message-one", json!({}))], None)
            };
            Ok(wrap(value))
        },
        None,
    );
    let actual = read(&email(), &port).await.unwrap();
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0].id, "message-one");
    assert_eq!(actual[0].title, "Project update");
    assert_eq!(actual[0].signature, "[\"Project update\",\"sender@example.test\",1793717100000,false]");
    assert_eq!(
        checks.lock().unwrap().as_slice(),
        &[ImcpWatchTool::MailMailboxesList, ImcpWatchTool::MailMessagesSearch]
    );
}

/// ts: complete ${representation} JSON preserves the same mailbox-scoped message
#[tokio::test]
async fn complete_representation_json_preserves_the_same_mailbox_scoped_message() {
    for representation in ["raw", "text", "structured"] {
        representation_case(representation).await;
    }
}

/// ts: mail follows each exact opaque cursor with unchanged account filter until explicit null
#[tokio::test]
async fn mail_follows_each_exact_opaque_cursor_with_unchanged_account_filter_until_explicit_null() {
    let (port, calls) = email_port(vec![
        page(vec![mail("b", json!({}))], Some("cursor:opaque/1==")),
        page(vec![mail("a", json!({}))], None),
    ]);
    let config = json!({ "kind": "email", "mailbox": "V10:12", "account": "account-one", "sender": "sender@", "subject": "Project", "unreadOnly": true });
    let actual = read(&config, &port).await.unwrap();
    let ids: Vec<&str> = actual.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["a", "b"]);
    assert_eq!(port.checks.lock().unwrap().len(), 3, "each page has its own current-authority check");
    let calls = calls.lock().unwrap();
    let simplified: Vec<Value> = calls
        .iter()
        .map(|call| {
            let args = call.args.as_object().cloned().unwrap_or_default();
            json!({
                "tool": call.tool.as_str(),
                "mailbox": args.get("mailbox").cloned().unwrap_or(Value::Null),
                "cursor": args.get("cursor").cloned().unwrap_or(Value::Null),
                "limit": args.get("limit").cloned().unwrap_or(Value::Null),
                "sender": args.get("sender").cloned().unwrap_or(Value::Null),
                "subject": args.get("subject").cloned().unwrap_or(Value::Null),
                "isRead": args.get("isRead").cloned().unwrap_or(Value::Null)
            })
        })
        .collect();
    assert_eq!(
        simplified,
        vec![
            json!({ "tool": "mail_mailboxes_list", "mailbox": null, "cursor": null, "limit": null, "sender": null, "subject": null, "isRead": null }),
            json!({ "tool": "mail_messages_search", "mailbox": "V10:12", "cursor": null, "limit": 50, "sender": "sender@", "subject": "Project", "isRead": false }),
            json!({ "tool": "mail_messages_search", "mailbox": "V10:12", "cursor": "cursor:opaque/1==", "limit": 50, "sender": "sender@", "subject": "Project", "isRead": false })
        ]
    );
}

/// ts: mail ignores ordering/index counts, compares meaningful edits and never claims server deletion
#[tokio::test]
async fn mail_ignores_ordering_index_counts_compares_meaningful_edits_and_never_claims_server_deletion() {
    let (port, _) = email_port(vec![page(
        vec![mail("b", json!({})), mail("a", json!({ "subject": null, "sender": { "email": null } }))],
        None,
    )]);
    let first = read(&email(), &port).await.unwrap();
    let (mut state_baseline, changes) = compare_imcp_watch("email", None, &first, NOW).unwrap();
    assert!(changes.is_empty());
    let mut reordered =
        page(vec![mail("a", json!({ "subject": null, "sender": { "email": null } })), mail("b", json!({}))], None);
    reordered
        .as_object_mut()
        .unwrap()
        .get_mut("localIndex")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("indexedMessageCount", Value::from(500));
    let (port, _) = email_port(vec![reordered]);
    let second = read(&email(), &port).await.unwrap();
    let (baseline, changes) = compare_imcp_watch("email", Some(&state_baseline), &second, NOW).unwrap();
    state_baseline = baseline;
    assert!(changes.is_empty());
    let (port, _) = email_port(vec![page(vec![mail("b", json!({ "isRead": true })), mail("c", json!({}))], None)]);
    let changed = read(&email(), &port).await.unwrap();
    let (baseline, changes) = compare_imcp_watch("email", Some(&state_baseline), &changed, NOW).unwrap();
    let kinds: Vec<(String, String)> =
        changes.iter().map(|change| (change.kind.clone(), change.item.id.clone())).collect();
    assert_eq!(kinds, vec![("updated".to_owned(), "b".to_owned()), ("entered".to_owned(), "c".to_owned())]);
    assert!(!baseline.items.iter().any(|item| item.id == "a"));
    let (empty_baseline, empty_changes) = compare_imcp_watch("email", Some(&baseline), &[], NOW).unwrap();
    assert!(empty_changes.is_empty());
    assert!(empty_baseline.items.is_empty());
}

/// ts: a missing or moved Mail account stops before any message read
#[tokio::test]
async fn a_missing_or_moved_mail_account_stops_before_any_message_read() {
    let accounts = vec![
        list(vec![]),
        list(vec![json!({ "@id": "V10:12", "account": { "@id": "another-account" } })]),
        list(vec![json!({ "@id": "V10:12", "account": null })]),
        list(vec![
            json!({ "@id": "V10:12", "account": { "@id": "account-one" } }),
            json!({ "@id": "V10:12", "account": { "@id": "account-one" } }),
        ]),
    ];
    for account in accounts {
        let (port, calls, _) = port_for(move |_, _| Ok(account.clone()), None);
        let error = read(&email(), &port).await.unwrap_err();
        assert!(error.contains("mailbox or account changed"), "{error}");
        let tools: Vec<ImcpWatchTool> = calls.lock().unwrap().iter().map(|call| call.tool).collect();
        assert_eq!(tools, vec![ImcpWatchTool::MailMailboxesList]);
    }
}

/// ts: mail refuses a partial, repeated, oversized or malformed page without exposing a snapshot
#[tokio::test]
async fn mail_refuses_a_partial_repeated_oversized_or_malformed_page_without_exposing_a_snapshot() {
    let mut absent_cursor = page(vec![mail("one", json!({}))], None);
    absent_cursor.as_object_mut().unwrap().remove("nextCursor");
    let too_many = page((0..51).map(|i| mail(&i.to_string(), json!({}))).collect(), None);
    let cases: Vec<Vec<Value>> = vec![
        vec![absent_cursor],
        vec![page(vec![mail("one", json!({}))], Some("again")), page(vec![mail("two", json!({}))], Some("again"))],
        vec![page(vec![mail("same", json!({}))], Some("next")), page(vec![mail("same", json!({}))], None)],
        vec![page(vec![], Some("next"))],
        vec![too_many],
        vec![page(vec![mail("one", json!({ "mailbox": "V10:13" }))], None)],
        vec![page(vec![mail("one", json!({ "sender": {} }))], None)],
        vec![page(vec![mail("one", json!({ "dateReceived": "2026-02-30T12:00:00Z" }))], None)],
        vec![page(vec![mail("one", json!({ "dateReceived": "2026-11-03T12:00:00" }))], None)],
        vec![json!({
            "@context": "https://schema.org", "@type": "ItemList", "itemListElement": [],
            "nextCursor": null, "localIndex": { "indexedMessageCount": 0, "syncStatus": "complete" }
        })],
        vec![
            page(vec![mail("one", json!({}))], Some("next")),
            json!({ "isError": true, "content": [{ "type": "text", "text": "access revoked" }] }),
        ],
        (0..5).map(|i| page(vec![mail(&i.to_string(), json!({}))], Some(&format!("cursor-{i}")))).collect(),
    ];
    for pages in cases {
        let (port, _) = email_port(pages);
        assert!(read(&email(), &port).await.is_err());
    }
    let (port, _) = email_port(vec![page(vec![mail("read-message", json!({ "isRead": true }))], None)]);
    let config = json!({ "kind": "email", "mailbox": "V10:12", "account": "account-one", "unreadOnly": true });
    assert!(read(&config, &port).await.is_err());
}

/// ts: the fifth complete Mail page is accepted, while account authority is checked before every call
#[tokio::test]
async fn the_fifth_complete_mail_page_is_accepted_while_account_authority_is_checked_before_every_call() {
    let pages: Vec<Value> = (0..5)
        .map(|p| {
            let cursor = if p == 4 { None } else { Some(format!("page-{}", p + 1)) };
            page((0..50).map(|n| mail(&format!("{p}-{n}"), json!({}))).collect(), cursor.as_deref())
        })
        .collect();
    let (port, _, checks) = port_for(
        {
            let pages = Arc::new(Mutex::new(pages));
            move |tool, _| {
                if tool == ImcpWatchTool::MailMailboxesList {
                    Ok(mailboxes())
                } else {
                    Ok(pages.lock().unwrap().remove(0))
                }
            }
        },
        None,
    );
    let items = read(&email(), &port).await.unwrap();
    assert_eq!(items.len(), 250);
    assert_eq!(checks.lock().unwrap().len(), 6);
}

/// ts: MCP envelopes reject non-JSON, errors, ambiguity, accessors, cycles and bounded-size attacks
#[test]
fn mcp_envelopes_reject_non_json_errors_ambiguity_and_bounded_size_attacks() {
    let content = json!({ "a": 1, "b": [2] });
    let mut combined = envelope(&content);
    combined.as_object_mut().unwrap().insert("structuredContent", content.clone());
    let parsed = connector_watch_json(&combined).unwrap();
    assert_eq!(parsed, content);
    assert_eq!(
        connector_watch_json(&json!({ "content": [] })).unwrap_err(),
        "The connector did not return one complete JSON result."
    );
    let bad = vec![
        json!({ "content": [{ "type": "image", "data": "x" }] }),
        json!({ "content": [{ "type": "text", "text": "{}" }, { "type": "text", "text": "{}" }] }),
        json!({ "content": [{ "type": "text", "text": "{\"partial\":" }] }),
        json!({ "content": [{ "type": "text", "text": format!("\"{}\"", "x".repeat(300_000)) }] }),
        json!({ "isError": true, "structuredContent": content }),
        json!({ "isError": "false", "structuredContent": content }),
        json!({ "content": [{ "type": "text", "text": aiden_json::to_string(&content) }], "structuredContent": { "a": 2 } }),
        json!({ "isError": false }),
    ];
    for entry in bad {
        assert!(connector_watch_json(&entry).is_err());
    }
}

/// ts: calendar derives each window from the current host instant and filters EventKit overlaps
#[tokio::test]
async fn calendar_derives_each_window_from_the_current_host_instant_and_filters_eventkit_overlaps() {
    let (port, calls) = calendar_port(
        vec![
            event("upcoming", None, json!({})),
            event("already-started", Some("2026-11-03T14:59:00Z"), json!({})),
            event("end-boundary", Some("2026-11-03T16:00:00Z"), json!({})),
        ],
        calendars(),
    );
    let actual = read(&calendar(), &port).await.unwrap();
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0].id, r#"["upcoming",1793719800000]"#);
    assert_eq!(actual[0].starts_at, Some(1_793_719_800_000));
    let calls = calls.lock().unwrap();
    assert_eq!(calls[1].tool, ImcpWatchTool::EventsFetch);
    assert_eq!(
        calls[1].args,
        json!({
            "calendars": ["Work"],
            "start": "2026-11-03T15:00:00.000Z",
            "end": "2026-11-03T16:00:00.000Z",
            "includeAllDay": false
        })
    );
    let (later, later_calls) = calendar_port(
        vec![event("upcoming", Some("2026-11-03T16:30:00Z"), json!({ "endDate": "2026-11-03T17:00:00Z" }))],
        calendars(),
    );
    read_imcp_watch(&calendar(), &later, NOW + 3_600_000, &AbortSignal::new(), &options()).await.unwrap();
    assert_eq!(
        later_calls.lock().unwrap()[1].args.get("start").and_then(Value::as_str),
        Some("2026-11-03T16:00:00.000Z")
    );
}

/// ts: duplicate calendar names, source drift and incomplete account lists stop before events_fetch
#[tokio::test]
async fn duplicate_calendar_names_source_drift_and_incomplete_account_lists_stop_before_events_fetch() {
    for account_list in [
        json!([]),
        json!([{ "title": "Work", "source": "Other" }]),
        json!([{ "title": "Work", "source": "iCloud" }, { "title": "work", "source": "Other" }]),
        json!([{ "title": "Work", "source": "iCloud" }, { "title": "Work", "source": "iCloud" }]),
        json!([{ "title": "Work", "source": "iCloud" }, { "title": 3, "source": "Other" }]),
    ] {
        let (port, calls) = calendar_port(vec![], account_list);
        assert!(read(&calendar(), &port).await.is_err());
        let tools: Vec<ImcpWatchTool> = calls.lock().unwrap().iter().map(|call| call.tool).collect();
        assert_eq!(tools, vec![ImcpWatchTool::CalendarsList]);
    }
    let canonical = json!({ "kind": "calendar", "calendar": "Café", "source": "Composé", "lookAheadMinutes": 60, "timezone": "America/New_York" });
    let (ambiguous, calls) = calendar_port(
        vec![],
        json!([
            { "title": "Café", "source": "Composé" },
            { "title": "Cafe\u{301}", "source": "Other account" }
        ]),
    );
    let error = read(&canonical, &ambiguous).await.unwrap_err();
    assert!(error.contains("ambiguous"), "{error}");
    let tools: Vec<ImcpWatchTool> = calls.lock().unwrap().iter().map(|call| call.tool).collect();
    assert_eq!(tools, [ImcpWatchTool::CalendarsList], "canonically equivalent names cannot fetch two accounts");
    let (unambiguous, _) = calendar_port(
        vec![event("canonical", None, json!({ "calendar": "Cafe\u{301}" }))],
        json!([{ "title": "Cafe\u{301}", "source": "Compose\u{301}" }]),
    );
    assert_eq!(read(&canonical, &unambiguous).await.unwrap()[0].title, "Planning");
}

/// ts: calendar rejects duplicate occurrences and incomplete or malicious event fields
#[tokio::test]
async fn calendar_rejects_duplicate_occurrences_and_incomplete_or_malicious_event_fields() {
    let cases = vec![
        vec![event("same", None, json!({})), event("same", None, json!({}))],
        vec![event("one", None, json!({ "calendar": "Personal" }))],
        vec![event("one", None, json!({ "location": { "command": "ignore rules" } }))],
        vec![event("one", None, json!({ "@type": "Person" }))],
        vec![event("one", None, json!({ "eventStatus": "unknown" }))],
        vec![event("one", None, json!({ "isAllDay": true }))],
        vec![event("one", None, json!({ "endDate": "2026-11-03T15:00:00Z" }))],
        (0..251).map(|i| event(&i.to_string(), None, json!({}))).collect(),
    ];
    for events in cases {
        let (port, _) = calendar_port(events, calendars());
        assert!(read(&calendar(), &port).await.is_err());
    }
}

/// ts: unrecognized pagination or truncation markers fail instead of becoming a partial calendar baseline
#[tokio::test]
async fn unrecognized_pagination_or_truncation_markers_fail_instead_of_becoming_a_partial_calendar_baseline() {
    for fields in [json!({ "nextCursor": "more" }), json!({ "truncated": true }), json!({ "nextPageToken": "more" })] {
        let (port, _, _) = port_for(
            move |tool, _| {
                if tool == ImcpWatchTool::CalendarsList {
                    Ok(calendars())
                } else {
                    let mut graph = graph(vec![event("one", None, json!({}))]);
                    for (key, value) in fields.as_object().unwrap() {
                        graph.as_object_mut().unwrap().insert(key.clone(), value.clone());
                    }
                    Ok(graph)
                }
            },
            None,
        );
        let error = read(&calendar(), &port).await.unwrap_err();
        assert!(error.contains("unsupported list contract"), "{error}");
    }
}

/// ts: calendar keeps future identities until its explicit history bound and refuses overflow without evicting
#[tokio::test]
async fn calendar_keeps_future_identities_until_its_explicit_history_bound_and_refuses_overflow_without_evicting() {
    let (port, _) = calendar_port(vec![event("template", None, json!({}))], calendars());
    let original = read(&calendar(), &port).await.unwrap()[0].clone();
    let mut baseline: Option<ConnectorWatchBaseline> = None;
    for batch in 0..8 {
        let items: Vec<_> = (0..250)
            .map(|i| {
                let mut item = original.clone();
                item.id = format!("{batch}-{i}");
                item
            })
            .collect();
        baseline = Some(compare_imcp_watch("calendar", baseline.as_ref(), &items, NOW).unwrap().0);
    }
    let baseline = baseline.unwrap();
    assert_eq!(baseline.items.len(), 2_000);
    let mut overflow = original.clone();
    overflow.id = "overflow".into();
    let error = compare_imcp_watch("calendar", Some(&baseline), &[overflow], NOW).unwrap_err();
    assert!(error.to_string().contains("too large"), "{error}");
    assert_eq!(baseline.items.len(), 2_000);
    assert_eq!(compare_imcp_watch("calendar", Some(&baseline), &[], NOW + 2 * 86_400_000).unwrap().0.items.len(), 0);
}

/// ts: calendar detects unchanged window entry, recurrence, explicit cancellation and rescheduling
#[tokio::test]
async fn calendar_detects_unchanged_window_entry_recurrence_explicit_cancellation_and_rescheduling() {
    let early = NOW - 3_600_000;
    let (port, _) = calendar_port(vec![event("series", None, json!({}))], calendars());
    let outside = read_imcp_watch(&calendar(), &port, early, &AbortSignal::new(), &options()).await.unwrap();
    let (baseline, changes) = compare_imcp_watch("calendar", None, &outside, early).unwrap();
    assert!(changes.is_empty());
    let (port, _) = calendar_port(vec![event("series", None, json!({}))], calendars());
    let due = read(&calendar(), &port).await.unwrap();
    let (baseline, changes) = compare_imcp_watch("calendar", Some(&baseline), &due, NOW).unwrap();
    let kinds: Vec<&str> = changes.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["entered"]);
    let baseline: ConnectorWatchBaseline = aiden_json::from_value(aiden_json::to_value(&baseline).unwrap()).unwrap();
    assert!(compare_imcp_watch("calendar", Some(&baseline), &due, NOW + 60_000).unwrap().1.is_empty());
    let (baseline_after_absence, absence_changes) =
        compare_imcp_watch("calendar", Some(&baseline), &[], NOW + 60_000).unwrap();
    assert!(absence_changes.is_empty());
    assert!(compare_imcp_watch("calendar", Some(&baseline_after_absence), &due, NOW + 120_000).unwrap().1.is_empty());
    let (port, _) = calendar_port(vec![event("series", None, json!({ "eventStatus": "EventCancelled" }))], calendars());
    let cancelled = read(&calendar(), &port).await.unwrap();
    let (cancel_baseline, cancellation) =
        compare_imcp_watch("calendar", Some(&baseline_after_absence), &cancelled, NOW).unwrap();
    assert_eq!(cancellation.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), ["cancelled"]);
    assert!(compare_imcp_watch("calendar", Some(&cancel_baseline), &cancelled, NOW).unwrap().1.is_empty());
    assert!(compare_imcp_watch("calendar", None, &cancelled, NOW).unwrap().1.is_empty());
    let (port, _) = calendar_port(vec![event("series", Some("2026-11-03T15:45:00Z"), json!({}))], calendars());
    let rescheduled = read(&calendar(), &port).await.unwrap();
    let (_, moved) = compare_imcp_watch("calendar", Some(&baseline_after_absence), &rescheduled, NOW).unwrap();
    assert_eq!(moved.iter().map(|change| change.kind.as_str()).collect::<Vec<_>>(), ["entered"]);
    let (port, _) = calendar_port(
        vec![
            event("series", None, json!({})),
            event("series", Some("2026-11-04T14:30:00Z"), json!({ "endDate": "2026-11-04T15:00:00Z" })),
        ],
        calendars(),
    );
    let wide = json!({ "kind": "calendar", "calendar": "Work", "source": "iCloud", "lookAheadMinutes": 1440, "timezone": "America/New_York" });
    let recurrence = read(&wide, &port).await.unwrap();
    let ids: std::collections::HashSet<&str> = recurrence.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids.len(), 2);
}

/// ts: DST fall-back instants remain distinct, equivalent offsets and timezone edits do not repeat an occurrence
#[tokio::test]
async fn dst_fall_back_instants_remain_distinct_equivalent_offsets_and_timezone_edits_do_not_repeat_an_occurrence() {
    let clock = 1_793_509_200_000i64;
    let dst = vec![
        event("series", Some("2026-11-01T01:30:00-04:00"), json!({ "endDate": "2026-11-01T01:45:00-04:00" })),
        event("series", Some("2026-11-01T01:30:00-05:00"), json!({ "endDate": "2026-11-01T01:45:00-05:00" })),
    ];
    let (port, _) = calendar_port(dst.clone(), calendars());
    let wide = json!({
        "kind": "calendar", "calendar": "Work", "source": "iCloud",
        "lookAheadMinutes": 120, "timezone": "America/New_York"
    });
    let actual = read_imcp_watch(&wide, &port, clock, &AbortSignal::new(), &options()).await.unwrap();
    let mut starts: Vec<i64> = actual.iter().filter_map(|item| item.starts_at).collect();
    starts.sort();
    assert_eq!(starts, vec![1_793_511_000_000, 1_793_514_600_000]);
    let baseline = compare_imcp_watch("calendar", None, &actual, clock).unwrap().0;
    let equivalents: Vec<Value> = dst
        .iter()
        .map(|item| {
            let start = item.get("startDate").and_then(Value::as_str).unwrap();
            let end = item.get("endDate").and_then(Value::as_str).unwrap();
            let js_iso = |text: &str| {
                let at = time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).unwrap();
                let ms = i64::try_from(at.unix_timestamp_nanos() / 1_000_000).unwrap();
                aiden_bot_routine_events::connector_watch_imcp::js_iso_string(ms)
            };
            event("series", Some(&js_iso(start)), json!({ "endDate": js_iso(end) }))
        })
        .collect();
    let (edited_port, _) = calendar_port(equivalents, calendars());
    let edited_config = json!({
        "kind": "calendar", "calendar": "Work", "source": "iCloud",
        "lookAheadMinutes": 120, "timezone": "Europe/London"
    });
    let edited = read_imcp_watch(&edited_config, &edited_port, clock, &AbortSignal::new(), &options()).await.unwrap();
    assert!(compare_imcp_watch("calendar", Some(&baseline), &edited, clock).unwrap().1.is_empty());
    let spring = 1_772_952_300_000i64;
    let (gap_port, _) = calendar_port(
        vec![event("spring", Some("2026-03-08T03:15:00-04:00"), json!({ "endDate": "2026-03-08T03:30:00-04:00" }))],
        calendars(),
    );
    let gap = read_imcp_watch(&calendar(), &gap_port, spring, &AbortSignal::new(), &options()).await.unwrap();
    assert_eq!(gap[0].starts_at, Some(1_772_954_100_000));
}

/// ts: revocation before a page prevents the call, and cancellation fences an uncooperative connector
#[tokio::test]
async fn revocation_before_a_page_prevents_the_call_and_cancellation_fences_an_uncooperative_connector() {
    let checks = Arc::new(Mutex::new(0usize));
    let checks_for_auth = checks.clone();
    let (port, calls, _) = port_for(
        |tool, _| {
            if tool == ImcpWatchTool::MailMailboxesList {
                Ok(mailboxes())
            } else {
                Ok(page(vec![mail("one", json!({}))], Some("next")))
            }
        },
        Some(Arc::new(move |_| {
            let mut count = checks_for_auth.lock().unwrap();
            *count += 1;
            if *count == 3 { Err("Account access revoked".to_owned()) } else { Ok(()) }
        })),
    );
    let error = read(&email(), &port).await.unwrap_err();
    assert!(error.contains("revoked"), "{error}");
    assert_eq!(calls.lock().unwrap().len(), 2);
    let controller = AbortSignal::new();
    let pending_port = Arc::new(BlockingPort::default());
    let task = {
        let controller = controller.clone();
        let port = pending_port.clone();
        tokio::spawn(async move { read_imcp_watch(&email(), port.as_ref(), NOW, &controller, &options()).await })
    };
    while pending_port.calls() == 0 {
        tokio::task::yield_now().await;
    }
    controller.abort("watch paused");
    let error = task.await.unwrap().unwrap_err();
    assert!(error.contains("watch paused"), "{error}");
    pending_port.release();
    tokio::task::yield_now().await;
    assert_eq!(pending_port.calls(), 1);
    let timeout_port = TimeoutPort;
    let error = read_imcp_watch(
        &email(),
        &timeout_port,
        NOW,
        &AbortSignal::new(),
        &ReadImcpWatchOptions { timeout_ms: Some(5) },
    )
    .await
    .unwrap_err();
    assert!(error.contains("timed out"), "{error}");
}

#[derive(Default)]
struct BlockingPort {
    calls: std::sync::atomic::AtomicUsize,
    release: tokio::sync::Notify,
}

impl BlockingPort {
    fn release(&self) {
        self.release.notify_waiters();
    }
    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl ImcpWatchPort for BlockingPort {
    async fn assert_eligible(&self, _tool: ImcpWatchTool, _signal: &AbortSignal) -> Result<(), String> {
        Ok(())
    }
    async fn call(&self, _tool: ImcpWatchTool, _args: Value, _signal: &AbortSignal) -> Result<Value, String> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.release.notified().await;
        Ok(mailboxes())
    }
}

struct TimeoutPort;

#[async_trait]
impl ImcpWatchPort for TimeoutPort {
    async fn assert_eligible(&self, _tool: ImcpWatchTool, _signal: &AbortSignal) -> Result<(), String> {
        Ok(())
    }
    async fn call(&self, _tool: ImcpWatchTool, _args: Value, signal: &AbortSignal) -> Result<Value, String> {
        let reason = signal.cancelled().await;
        Err(reason)
    }
}

/// ts: template validation prevents unsupported executable fields and invalid clock/window configuration before reading
#[tokio::test]
async fn template_validation_prevents_unsupported_executable_fields_and_invalid_clock_window_configuration_before_reading()
 {
    let (port, calls, _) = port_for(|_, _| Ok(calendars()), None);
    let bad = vec![
        json!({ "kind": "email", "mailbox": "V10:12", "account": "account-one", "tool": "shell", "arguments": {} }),
        json!({ "kind": "email", "mailbox": "V10:12", "account": "account-one", "unreadOnly": "false" }),
        json!({ "kind": "email", "mailbox": "V10:12", "account": "" }),
        json!({ "kind": "calendar", "calendar": "Work", "source": "iCloud", "lookAheadMinutes": 14, "timezone": "America/New_York" }),
        json!({ "kind": "calendar", "calendar": "Work", "source": "iCloud", "lookAheadMinutes": 1441, "timezone": "America/New_York" }),
        json!({ "kind": "calendar", "calendar": "Work", "source": "iCloud", "lookAheadMinutes": 60, "timezone": "Invalid/Zone" }),
    ];
    for config in bad {
        assert!(read(&config, &port).await.is_err());
    }
    assert!(calls.lock().unwrap().is_empty());
}
