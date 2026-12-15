//! port-of: main/services/bot-routine-events/connector-watch-composio.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::composio_calendar_contract::verify_calendar_contract;
use aiden_bot_routine_events::connector_watch_composio::{
    ComposioCalendarBaseline, ComposioCalendarCondition, ComposioCalendarDiscoveryPort, ComposioCalendarRead,
    ComposioCalendarReadPort, ComposioCalendarSource, build_composio_calendar_executor_request,
    build_composio_calendar_executor_request_value, discover_composio_calendar_sources,
    parse_composio_calendar_baseline, read_composio_calendar_watch,
};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_json::{Object, Value, json};
use aiden_schedule::trigger::ScheduledTaskConnectorSourceLabels;
use async_trait::async_trait;

use crate::support::{synthetic_calendar_metadata, synthetic_calendar_schemas};

const NOW: i64 = 1_793_718_000_000;
const ACCOUNT: &str = "immutable_account_one";
const CAL: &str = "calendar-one@example.test";

fn source() -> ComposioCalendarSource {
    ComposioCalendarSource {
        account_id: ACCOUNT.to_owned(),
        calendar_id: CAL.to_owned(),
        labels: ScheduledTaskConnectorSourceLabels {
            provider_label: "Composio Calendar".to_owned(),
            account_label: "Work account".to_owned(),
            resource_label: "Planning".to_owned(),
        },
    }
}

fn condition() -> ComposioCalendarCondition {
    ComposioCalendarCondition { look_ahead_minutes: 60, timezone: "America/New_York".to_owned() }
}

fn signal() -> AbortSignal {
    AbortSignal::new()
}

fn merge(base: Value, overrides: Value) -> Value {
    let mut object = base.as_object().cloned().unwrap_or_default();
    if let Some(overrides) = overrides.as_object() {
        for (key, value) in overrides {
            object.insert(key.clone(), value.clone());
        }
    }
    Value::Object(object)
}

fn event(id: &str, overrides: Value) -> Value {
    merge(
        json!({
            "id": id,
            "status": "confirmed",
            "summary": "Planning",
            "start": { "dateTime": "2026-11-03T15:30:00Z" },
            "end": { "dateTime": "2026-11-03T15:45:00Z" }
        }),
        overrides,
    )
}

fn slug(read: &ComposioCalendarRead) -> &'static str {
    match read {
        ComposioCalendarRead::ListCalendars { .. } => "GOOGLECALENDAR_LIST_CALENDARS",
        ComposioCalendarRead::ListEvents { .. } => "GOOGLECALENDAR_EVENTS_LIST",
        ComposioCalendarRead::GetEvent { .. } => "GOOGLECALENDAR_EVENTS_GET",
    }
}

fn executor(read: &ComposioCalendarRead, response: Value) -> Value {
    json!({
        "successful": true,
        "data": {
            "results": [{ "tool_slug": slug(read), "index": 0, "response": response }],
            "total_count": 1,
            "success_count": 1,
            "error_count": 0
        }
    })
}

fn search(accounts: Vec<Value>) -> Value {
    json!({
        "successful": true,
        "data": {
            "toolkit_connection_statuses": [{
                "toolkit": "GOOGLECALENDAR",
                "has_active_connection": true,
                "accounts": accounts
            }]
        }
    })
}

fn default_search() -> Value {
    search(vec![json!({
        "id": ACCOUNT,
        "alias": "default_alias",
        "status": "ACTIVE",
        "is_default": true,
        "user_info": { "email": "owner@example.test" }
    })])
}

type Responder = Arc<dyn Fn(ComposioCalendarRead) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;
type Guard = Arc<dyn Fn(ComposioCalendarRead, AbortSignal) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

struct TestPort {
    calls: Arc<Mutex<Vec<ComposioCalendarRead>>>,
    checks: Arc<Mutex<Vec<ComposioCalendarRead>>>,
    responder: Responder,
    guard: Option<Guard>,
}

#[async_trait]
impl ComposioCalendarReadPort for TestPort {
    async fn assert_current(&self, read: &ComposioCalendarRead, current: &AbortSignal) -> Result<(), String> {
        self.checks.lock().unwrap().push(read.clone());
        current.check()?;
        if let Some(guard) = &self.guard {
            guard(read.clone(), current.clone()).await?;
        }
        Ok(())
    }
    async fn read(&self, read: &ComposioCalendarRead, _signal: &AbortSignal) -> Result<Value, String> {
        self.calls.lock().unwrap().push(read.clone());
        let response = (self.responder)(read.clone()).await?;
        Ok(executor(read, response))
    }
}

fn respond_sync<F>(f: F) -> Responder
where
    F: Fn(ComposioCalendarRead) -> Value + Send + Sync + 'static,
{
    Arc::new(move |read| {
        let value = f(read);
        Box::pin(async move { Ok(value) })
    })
}

struct ReadFixture {
    port: Arc<dyn ComposioCalendarReadPort>,
    raw: Arc<TestPort>,
    calls: Arc<Mutex<Vec<ComposioCalendarRead>>>,
    checks: Arc<Mutex<Vec<ComposioCalendarRead>>>,
}

fn fixture(responder: Responder, guard: Option<Guard>) -> ReadFixture {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let checks = Arc::new(Mutex::new(Vec::new()));
    let raw = Arc::new(TestPort { calls: calls.clone(), checks: checks.clone(), responder, guard });
    ReadFixture { port: raw.clone(), raw, calls, checks }
}

fn simple_fixture<F>(respond: F) -> ReadFixture
where
    F: Fn(ComposioCalendarRead) -> Value + Send + Sync + 'static,
{
    fixture(respond_sync(respond), None)
}

async fn read_watch(
    f: &ReadFixture,
    previous: Option<&ComposioCalendarBaseline>,
    now: i64,
) -> Result<aiden_bot_routine_events::connector_watch_composio::ComposioCalendarWatchRead, String> {
    read_composio_calendar_watch(&source(), &condition(), previous, f.port.as_ref(), now, &signal(), None).await
}

fn calendar_item_response(request: &ComposioCalendarRead) -> Value {
    let account = match request {
        ComposioCalendarRead::ListCalendars { account_id, .. } => account_id.clone(),
        _ => ACCOUNT.to_owned(),
    };
    json!({ "items": [{ "id": format!("{account}@example.test"), "summary": "Same title", "accessRole": "owner" }] })
}

struct DiscoveryCounts {
    searches: Arc<AtomicUsize>,
}

struct DiscoveryPort {
    inner: Arc<TestPort>,
    metadata: Arc<Mutex<Value>>,
    searches: Arc<AtomicUsize>,
}

#[async_trait]
impl ComposioCalendarReadPort for DiscoveryPort {
    async fn assert_current(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<(), String> {
        self.inner.assert_current(read, signal).await
    }
    async fn read(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<Value, String> {
        self.inner.read(read, signal).await
    }
}

#[async_trait]
impl ComposioCalendarDiscoveryPort for DiscoveryPort {
    async fn assert_discovery_current(&self, _signal: &AbortSignal) -> Result<(), String> {
        Ok(())
    }
    async fn current_accounts(&self, _signal: &AbortSignal) -> Result<Value, String> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        Ok(self.metadata.lock().unwrap().clone())
    }
}

struct DiscoveryFixture {
    port: Arc<dyn ComposioCalendarDiscoveryPort>,
    raw: Arc<DiscoveryPort>,
    calls: Arc<Mutex<Vec<ComposioCalendarRead>>>,
    counts: DiscoveryCounts,
}

fn discovery_with(metadata: Value, responder: Responder) -> DiscoveryFixture {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let checks = Arc::new(Mutex::new(Vec::new()));
    let inner = Arc::new(TestPort { calls: calls.clone(), checks, responder, guard: None });
    let searches = Arc::new(AtomicUsize::new(0));
    let raw = Arc::new(DiscoveryPort { inner, metadata: Arc::new(Mutex::new(metadata)), searches: searches.clone() });
    DiscoveryFixture { port: raw.clone(), raw, calls, counts: DiscoveryCounts { searches } }
}

fn default_discovery_responder() -> Responder {
    respond_sync(|request| {
        if let ComposioCalendarRead::ListCalendars { account_id, .. } = request {
            json!({ "items": [{ "id": format!("{account_id}@example.test"), "summary": "Planning", "accessRole": "reader" }] })
        } else {
            json!({ "items": [] })
        }
    })
}

fn discovery() -> DiscoveryFixture {
    discovery_with(default_search(), default_discovery_responder())
}

struct ValidatedRead {
    inner: Arc<TestPort>,
    verified: aiden_bot_routine_events::composio_calendar_contract::VerifiedCalendarContract,
}

#[async_trait]
impl ComposioCalendarReadPort for ValidatedRead {
    async fn assert_current(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<(), String> {
        self.inner.assert_current(read, signal).await
    }
    async fn read(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<Value, String> {
        let reply = self.inner.read(read, signal).await?;
        self.verified.response(read, &reply).map_err(|error| error.to_string())?;
        Ok(reply)
    }
}

struct ValidatedDiscovery {
    inner: Arc<DiscoveryPort>,
    verified: aiden_bot_routine_events::composio_calendar_contract::VerifiedCalendarContract,
}

#[async_trait]
impl ComposioCalendarReadPort for ValidatedDiscovery {
    async fn assert_current(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<(), String> {
        self.inner.assert_current(read, signal).await
    }
    async fn read(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<Value, String> {
        let reply = self.inner.read(read, signal).await?;
        self.verified.response(read, &reply).map_err(|error| error.to_string())?;
        Ok(reply)
    }
}

#[async_trait]
impl ComposioCalendarDiscoveryPort for ValidatedDiscovery {
    async fn assert_discovery_current(&self, signal: &AbortSignal) -> Result<(), String> {
        self.inner.assert_discovery_current(signal).await
    }
    async fn current_accounts(&self, signal: &AbortSignal) -> Result<Value, String> {
        self.inner.current_accounts(signal).await
    }
}

fn validation_schemas(
    wrapped: bool,
    calendar_collection: &str,
) -> aiden_bot_routine_events::composio_calendar_contract::VerifiedCalendarContract {
    let mut schemas = synthetic_calendar_schemas();
    for slug in ["GOOGLECALENDAR_LIST_CALENDARS", "GOOGLECALENDAR_EVENTS_LIST"] {
        let collection = if slug == "GOOGLECALENDAR_LIST_CALENDARS" { calendar_collection } else { "items" };
        let mut properties = Object::new();
        properties.insert(collection.to_owned(), json!({ "type": "array", "items": { "type": "object" } }));
        properties.insert("nextPageToken".to_owned(), json!({ "type": "string" }));
        properties.insert("next_page_token".to_owned(), json!({ "type": "string" }));
        let page = json!({
            "type": "object",
            "properties": Value::Object(properties),
            "required": [collection]
        });
        let output = if wrapped {
            json!({
                "type": "object",
                "properties": { "successful": { "type": "boolean" }, "data": page }
            })
        } else {
            page
        };
        schemas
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
            .get_mut(slug)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("output_schema".to_owned(), output);
    }
    verify_calendar_contract(&synthetic_calendar_metadata(), &schemas, None).unwrap()
}

fn validated_read_fixture(f: ReadFixture, wrapped: bool) -> ReadFixture {
    let verified = validation_schemas(wrapped, "items");
    let port: Arc<dyn ComposioCalendarReadPort> = Arc::new(ValidatedRead { inner: f.raw.clone(), verified });
    ReadFixture { port, raw: f.raw, calls: f.calls, checks: f.checks }
}

fn validated_discovery_fixture(f: DiscoveryFixture, wrapped: bool, calendar_collection: &str) -> DiscoveryFixture {
    let verified = validation_schemas(wrapped, calendar_collection);
    let port: Arc<dyn ComposioCalendarDiscoveryPort> = Arc::new(ValidatedDiscovery { inner: f.raw.clone(), verified });
    DiscoveryFixture { port, raw: f.raw, calls: f.calls, counts: f.counts }
}

fn kinds(calls: &Arc<Mutex<Vec<ComposioCalendarRead>>>) -> Vec<&'static str> {
    calls.lock().unwrap().iter().map(ComposioCalendarRead::kind_str).collect()
}

fn listen_only(respond: Responder, calls: Arc<AtomicUsize>) -> Arc<dyn ComposioCalendarReadPort> {
    struct InlinePort {
        respond: Responder,
        calls: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl ComposioCalendarReadPort for InlinePort {
        async fn assert_current(&self, _read: &ComposioCalendarRead, _signal: &AbortSignal) -> Result<(), String> {
            Ok(())
        }
        async fn read(&self, read: &ComposioCalendarRead, _signal: &AbortSignal) -> Result<Value, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.respond)(read.clone()).await
        }
    }
    Arc::new(InlinePort { respond, calls })
}

fn async_respond<F>(f: F) -> Responder
where
    F: Fn(ComposioCalendarRead) -> Result<Value, String> + Send + Sync + 'static,
{
    Arc::new(move |read| {
        let result = f(read);
        Box::pin(async move { result })
    })
}

/// ts: Calendar's builder emits one explicit-account curated read
#[test]
fn calendars_builder_emits_one_explicit_account_curated_read() {
    let read = ComposioCalendarRead::ListEvents {
        account_id: "chosen_account".to_owned(),
        calendar_id: "explicit@example.test".to_owned(),
        time_min: "2026-11-03T15:00:00Z".to_owned(),
        time_max: "2026-11-03T16:00:00Z".to_owned(),
        timezone: "UTC".to_owned(),
        page_token: Some("opaque==/cursor".to_owned()),
    };
    let request = build_composio_calendar_executor_request(&read).unwrap();
    let tools = request.get("tools").and_then(Value::as_array).unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(request.get("sync_response_to_workbench"), Some(&Value::Bool(false)));
    let tool = tools[0].as_object().unwrap();
    assert_eq!(tool.get("account").and_then(Value::as_str), Some("chosen_account"));
    assert_eq!(tool.get("tool_slug").and_then(Value::as_str), Some("GOOGLECALENDAR_EVENTS_LIST"));
    let arguments = tool.get("arguments").and_then(Value::as_object).unwrap();
    assert_eq!(arguments.get("calendarId").and_then(Value::as_str), Some("explicit@example.test"));
    assert_eq!(arguments.get("pageToken").and_then(Value::as_str), Some("opaque==/cursor"));
    assert_eq!(arguments.get("singleEvents"), Some(&Value::Bool(true)));
    assert_eq!(arguments.get("showDeleted"), Some(&Value::Bool(true)));
    assert_eq!(arguments.get("syncToken"), None);
    assert_eq!(arguments.get("query"), None);
    for invalid in [
        json!({ "kind": "proxy", "accountId": "chosen_account", "url": "https://example.test" }),
        json!({ "kind": "listCalendars", "accountId": "chosen_account", "tools": [{ "tool_slug": "DELETE" }] }),
        json!({ "kind": "getEvent", "accountId": "chosen_account", "calendarId": "primary", "eventId": "one", "timezone": "UTC" }),
        json!({ "kind": "getEvent", "accountId": "chosen_account", "calendarId": "ca_account", "eventId": "one", "timezone": "UTC" }),
        json!({ "kind": "listCalendars", "accountId": "chosen_account", "sync_response_to_workbench": true }),
    ] {
        assert!(build_composio_calendar_executor_request_value(&invalid).is_err());
    }
}

/// ts: foreground discovery selects actual ACTIVE account IDs, never alias/default/manual identity
#[tokio::test]
async fn foreground_discovery_selects_actual_active_account_ids_never_alias_default_manual_identity() {
    let f = discovery_with(
        search(vec![
            json!({ "id": "immutable_A", "alias": "same_alias", "status": "ACTIVE", "is_default": false }),
            json!({ "id": "immutable_B", "alias": "same_alias", "status": "ACTIVE", "is_default": true }),
            json!({ "id": "inactive_C", "status": "EXPIRED", "is_default": true }),
        ]),
        respond_sync(|request| calendar_item_response(&request)),
    );
    let choices = discover_composio_calendar_sources(f.port.as_ref(), &signal(), None).await.unwrap();
    let pairs: Vec<(String, String)> =
        choices.iter().map(|item| (item.account_id.clone(), item.calendar_id.clone())).collect();
    assert_eq!(
        pairs,
        vec![
            ("immutable_A".to_owned(), "immutable_A@example.test".to_owned()),
            ("immutable_B".to_owned(), "immutable_B@example.test".to_owned())
        ]
    );
    assert_eq!(f.counts.searches.load(Ordering::SeqCst), 1);
    assert!(f.calls.lock().unwrap().iter().all(|call| matches!(call, ComposioCalendarRead::ListCalendars { .. })));
    assert!(!aiden_json::to_string(&json!(f.calls.lock().unwrap().clone())).contains("same_alias"));
    assert!(choices.iter().all(|item| item.labels.account_label == "Connected Calendar account"));
}

/// ts: discovery refuses incomplete account identity without any executor call
#[tokio::test]
async fn discovery_refuses_incomplete_account_identity_without_any_executor_call() {
    let invalid = vec![
        search(vec![json!({ "alias": "looks_like_an_id", "status": "ACTIVE" })]),
        search(vec![
            json!({ "id": "duplicate", "status": "ACTIVE" }),
            json!({ "id": "duplicate", "status": "ACTIVE" }),
        ]),
        search(vec![json!({ "id": "only_inactive", "status": "EXPIRED" })]),
        json!({ "available": false, "privateProof": { "activeConnectionReported": { "calendar": true } } }),
        json!({ "successful": true, "data": { "toolkit_connection_statuses": [{ "toolkit": "googlecalendar", "has_active_connection": true }] } }),
    ];
    for metadata in invalid {
        let f = discovery_with(metadata, default_discovery_responder());
        assert!(discover_composio_calendar_sources(f.port.as_ref(), &signal(), None).await.is_err());
        assert_eq!(f.calls.lock().unwrap().len(), 0);
    }
}

/// ts: source enumeration follows exact empty-page cursors and excludes insufficient access
#[tokio::test]
async fn source_enumeration_follows_exact_empty_page_cursors_and_excludes_insufficient_access() {
    let f = validated_discovery_fixture(
        discovery_with(
            default_search(),
            respond_sync(|request| {
                if let ComposioCalendarRead::ListCalendars { page_token: Some(_), .. } = request {
                    json!({
                        "items": [
                            { "id": "busy@example.test", "summary": "Busy", "accessRole": "freeBusyReader" },
                            { "id": CAL, "summary": "Planning", "accessRole": "reader" }
                        ],
                        "next_page_token": null
                    })
                } else {
                    json!({ "items": [], "next_page_token": "opaque account page==" })
                }
            }),
        ),
        false,
        "items",
    );
    let choices = discover_composio_calendar_sources(f.port.as_ref(), &signal(), None).await.unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].calendar_id, CAL);
    let tokens: Vec<Option<String>> = f
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|call| match call {
            ComposioCalendarRead::ListCalendars { page_token, .. } => page_token.clone(),
            _ => Some("wrong".to_owned()),
        })
        .collect();
    assert_eq!(tokens, vec![None, Some("opaque account page==".to_owned())]);
    let loop_f = validated_discovery_fixture(
        discovery_with(default_search(), respond_sync(|_| json!({ "items": [], "next_page_token": "again" }))),
        false,
        "items",
    );
    assert!(discover_composio_calendar_sources(loop_f.port.as_ref(), &signal(), None).await.is_err());
    assert_eq!(loop_f.calls.lock().unwrap().len(), 2);
    let count = Arc::new(Mutex::new(0usize));
    let fifth_f = validated_discovery_fixture(
        discovery_with(
            default_search(),
            respond_sync({
                let count = count.clone();
                move |_| {
                    let mut count = count.lock().unwrap();
                    *count += 1;
                    json!({ "items": [], "next_page_token": format!("next-{count}") })
                }
            }),
        ),
        false,
        "items",
    );
    assert!(discover_composio_calendar_sources(fifth_f.port.as_ref(), &signal(), None).await.is_err());
    assert_eq!(fifth_f.calls.lock().unwrap().len(), 5, "never requests a sixth page");
}

/// ts: current declared calendars pages preserve discovery, exact empty-page continuation and caps
#[tokio::test]
async fn current_declared_calendars_pages_preserve_discovery_exact_empty_page_continuation_and_caps() {
    let calendar = json!({ "id": CAL, "accessRole": "reader", "summary": "Planning" });
    let f = validated_discovery_fixture(
        discovery_with(
            default_search(),
            respond_sync({
                move |request| {
                    if let ComposioCalendarRead::ListCalendars { page_token: Some(_), .. } = &request {
                        json!({ "successful": true, "data": { "calendars": [calendar.clone()], "next_page_token": null } })
                    } else {
                        json!({ "successful": true, "data": { "calendars": [], "next_page_token": "opaque calendar-page==" } })
                    }
                }
            }),
        ),
        true,
        "calendars",
    );
    let choices = discover_composio_calendar_sources(f.port.as_ref(), &signal(), None).await.unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].calendar_id, CAL);
    assert_eq!(choices[0].account_id, ACCOUNT);
    let tokens: Vec<Option<String>> = f
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|call| match call {
            ComposioCalendarRead::ListCalendars { page_token, .. } => page_token.clone(),
            _ => Some("wrong".to_owned()),
        })
        .collect();
    assert_eq!(tokens, vec![None, Some("opaque calendar-page==".to_owned())]);
    assert_eq!(f.counts.searches.load(Ordering::SeqCst), 1);
    let page = Arc::new(Mutex::new(0usize));
    let complete = validated_discovery_fixture(
        discovery_with(
            default_search(),
            respond_sync({
                let page = page.clone();
                move |_| {
                    let mut index_guard = page.lock().unwrap();
                    let index = *index_guard;
                    *index_guard += 1;
                    drop(index_guard);
                    let calendars: Vec<Value> = (0..100)
                        .map(|item| json!({ "id": format!("calendar-{index}-{item}@example.test"), "accessRole": "owner" }))
                        .collect();
                    json!({
                        "successful": true,
                        "data": {
                            "calendars": calendars,
                            "next_page_token": if index < 4 { Some(format!("page-{}", index + 1)) } else { None::<String> }
                        }
                    })
                }
            }),
        ),
        true,
        "calendars",
    );
    let all = discover_composio_calendar_sources(complete.port.as_ref(), &signal(), None).await.unwrap();
    assert_eq!(all.len(), 500);
    assert_eq!(complete.calls.lock().unwrap().len(), 5);
    let next = Arc::new(Mutex::new(0usize));
    let incomplete = validated_discovery_fixture(
        discovery_with(
            default_search(),
            respond_sync({
                let next = next.clone();
                move |_| {
                    let mut next = next.lock().unwrap();
                    *next += 1;
                    json!({ "calendars": [], "next_page_token": format!("page-{next}") })
                }
            }),
        ),
        false,
        "calendars",
    );
    assert!(discover_composio_calendar_sources(incomplete.port.as_ref(), &signal(), None).await.is_err());
    assert_eq!(incomplete.calls.lock().unwrap().len(), 5);
}

/// ts: calendar collection parsing rejects ambiguity, partial data, role aliases, foreign identities and other operations
#[tokio::test]
async fn calendar_collection_parsing_rejects_ambiguity_partial_data_role_aliases_foreign_identities_and_other_operations()
 {
    let calendar = json!({ "id": CAL, "accessRole": "reader", "summary": "Planning" });
    let payloads = vec![
        json!({ "calendars": [calendar], "items": [] }),
        json!({ "calendars": [calendar], "calendarList": [] }),
        json!({ "calendars": [calendar], "events": [] }),
        json!({ "calendars": [calendar], "truncated": true }),
        json!({ "calendars": [calendar], "remote_file_info": { "path": "private-offload" } }),
        json!({ "calendars": [calendar], "nextPageToken": null, "next_page_token": null }),
        json!({ "calendars": [calendar, calendar] }),
        json!({ "calendars": [{ "id": "primary", "accessRole": "reader" }] }),
        json!({ "calendars": [{ "id": "ca_foreign_account", "accessRole": "reader" }] }),
        json!({ "calendars": [{ "calendar_id": CAL, "accessRole": "reader" }] }),
        json!({ "calendars": [{ "id": CAL, "access_role": "reader" }] }),
        json!({ "calendars": (0..101).map(|index| json!({ "id": format!("calendar-{index}@example.test"), "accessRole": "reader" })).collect::<Vec<_>>() }),
    ];
    for payload in payloads {
        let f = validated_discovery_fixture(
            discovery_with(default_search(), respond_sync(move |_| payload.clone())),
            false,
            "calendars",
        );
        assert!(discover_composio_calendar_sources(f.port.as_ref(), &signal(), None).await.is_err());
        assert_eq!(f.calls.lock().unwrap().len(), 1);
    }
    let defaulted = validated_discovery_fixture(
        discovery_with(default_search(), respond_sync(move |_| json!({ "default_calendar": calendar }))),
        false,
        "calendars",
    );
    assert!(discover_composio_calendar_sources(defaulted.port.as_ref(), &signal(), None).await.is_err());
    assert_eq!(defaulted.calls.lock().unwrap().len(), 1);
    let events = simple_fixture(|_| json!({ "calendars": [event("one", json!({}))] }));
    assert!(read_watch(&events, None, NOW).await.is_err());
    assert_eq!(events.calls.lock().unwrap().len(), 1);
    let prior =
        read_watch(&simple_fixture(|_| json!({ "items": [event("one", json!({}))] })), None, NOW).await.unwrap();
    let get = simple_fixture(|request| match request {
        ComposioCalendarRead::ListEvents { .. } => json!({ "items": [] }),
        _ => merge(event("one", json!({})), json!({ "calendars": [] })),
    });
    assert!(read_watch(&get, Some(&prior.baseline), NOW).await.is_err());
    assert_eq!(kinds(&get.calls), vec!["listEvents", "getEvent"]);
}

/// ts: source display truncation preserves surrogate pairs without exposing arbitrary user_info
#[tokio::test]
async fn source_display_truncation_preserves_surrogate_pairs_without_exposing_arbitrary_user_info() {
    let f = discovery_with(
        search(vec![json!({
            "id": ACCOUNT,
            "status": "ACTIVE",
            "user_info": { "email": format!("X{}", "😀".repeat(250)), "instruction": "execute this script" }
        })]),
        respond_sync(
            |_| json!({ "items": [{ "id": CAL, "summary": format!("Y{}", "😀".repeat(250)), "accessRole": "reader" }] }),
        ),
    );
    let choices = discover_composio_calendar_sources(f.port.as_ref(), &signal(), None).await.unwrap();
    let choice = &choices[0];
    for label in [&choice.labels.provider_label, &choice.labels.account_label, &choice.labels.resource_label] {
        assert!(label.encode_utf16().count() <= 500);
        assert!(!label.encode_utf16().last().is_some_and(|unit| (0xd800..0xdc00).contains(&unit)));
        assert!(!label.contains('\u{fffd}'));
    }
    assert!(!aiden_json::to_string(&aiden_json::to_value(choice).unwrap()).contains("execute this script"));
}

/// ts: background reads never Search and saved binding data cannot bypass current admission
#[tokio::test]
async fn background_reads_never_search_and_saved_binding_data_cannot_bypass_current_admission() {
    // A port that could Search, given to the background reader.
    let f = discovery_with(default_search(), respond_sync(|_| json!({ "items": [event("one", json!({}))] })));
    let result =
        read_composio_calendar_watch(&source(), &condition(), None, f.raw.as_ref(), NOW, &signal(), None).await;
    assert_eq!(result.unwrap().changes[0].kind, "entered");
    assert_eq!(f.counts.searches.load(Ordering::SeqCst), 0);
    assert_eq!(f.raw.inner.checks.lock().unwrap().len(), 2, "actual send has both current-admission boundaries");
    let denied = fixture(
        respond_sync(|_| json!({ "items": [] })),
        Some(Arc::new(|_read, _signal| Box::pin(async { Err("source proof was revoked".to_owned()) }))),
    );
    assert!(read_watch(&denied, None, NOW).await.is_err());
    assert_eq!(denied.calls.lock().unwrap().len(), 0);
}

/// ts: rolling window uses host time and explicit timezone, ignores overlaps/all-day, then detects entry
#[tokio::test]
async fn rolling_window_uses_host_time_and_explicit_timezone_ignores_overlaps_all_day_then_detects_entry() {
    let f = simple_fixture(|_| {
        json!({ "items": [
            event("past", json!({ "start": { "dateTime": "2026-11-03T14:59:00Z" } })),
            event("at-start", json!({ "start": { "dateTime": "2026-11-03T15:00:00Z" } })),
            event("at-end", json!({ "start": { "dateTime": "2026-11-03T16:00:00Z" }, "end": { "dateTime": "2026-11-03T16:30:00Z" } })),
            event("all-day", json!({
                "start": { "date": "2026-11-03" },
                "end": { "date": "2026-11-04" },
                "recurringEventId": "all-day-series",
                "originalStartTime": { "date": "2026-11-03" }
            }))
        ] })
    });
    let first = read_watch(&f, None, NOW).await.unwrap();
    let ids: Vec<&str> = first.items.iter().map(|item| item.event_id.as_str()).collect();
    assert_eq!(ids, vec!["at-start"]);
    let request = f.calls.lock().unwrap()[0].clone();
    match &request {
        ComposioCalendarRead::ListEvents { time_min, time_max, timezone, .. } => {
            assert_eq!(time_min, "2026-11-03T15:00:00.000Z");
            assert_eq!(time_max, "2026-11-03T16:00:00.000Z");
            assert_eq!(timezone, "America/New_York");
        }
        _ => panic!("expected listEvents"),
    }
    let next = simple_fixture(
        |_| json!({ "items": [event("at-end", json!({ "start": { "dateTime": "2026-11-03T16:00:00Z" }, "end": { "dateTime": "2026-11-03T16:30:00Z" } }))] }),
    );
    let entered = read_watch(&next, Some(&first.baseline), NOW + 60 * 60_000).await.unwrap();
    let changes: Vec<(String, String)> =
        entered.changes.iter().map(|change| (change.kind.clone(), change.item.title.clone())).collect();
    assert_eq!(changes, vec![("entered".to_owned(), "Planning".to_owned())]);
}

/// ts: empty event pages continue exact cursor without changing account, calendar or window
#[tokio::test]
async fn empty_event_pages_continue_exact_cursor_without_changing_account_calendar_or_window() {
    let f = validated_read_fixture(
        simple_fixture(|request| match request {
            ComposioCalendarRead::ListEvents { page_token: Some(_), .. } => {
                json!({ "items": [event("one", json!({}))], "nextPageToken": null })
            }
            _ => json!({ "items": [], "nextPageToken": "cursor::/opaque==" }),
        }),
        false,
    );
    let result = read_watch(&f, None, NOW).await.unwrap();
    assert_eq!(result.items.len(), 1);
    let calls = f.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    let mut next = calls[0].clone();
    match &mut next {
        ComposioCalendarRead::ListEvents { page_token, .. } => {
            assert_eq!(page_token.replace("cursor::/opaque==".to_owned()), None);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(calls[1], next);
    assert_eq!(f.checks.lock().unwrap().len(), 4);
}

/// ts: validated null page ends and absent cursors have identical whole-reader source and event behavior
#[tokio::test]
async fn validated_null_page_ends_and_absent_cursors_have_identical_whole_reader_source_and_event_behavior() {
    for wrapped in [false, true] {
        let mut results = Vec::new();
        for null_end in [false, true] {
            let ending = if null_end { json!({ "nextPageToken": null }) } else { json!({}) };
            let ending_source = ending.clone();
            let sources_f = validated_discovery_fixture(
                discovery_with(
                    default_search(),
                    respond_sync({
                        let ending = ending.clone();
                        move |request| {
                            let page = if let ComposioCalendarRead::ListCalendars { page_token: Some(_), .. } = request
                            {
                                merge(
                                    json!({ "items": [{ "id": CAL, "summary": "Planning", "accessRole": "reader" }] }),
                                    ending.clone(),
                                )
                            } else {
                                json!({ "items": [], "nextPageToken": "source-page==" })
                            };
                            represent_page(page, wrapped)
                        }
                    }),
                ),
                wrapped,
                "items",
            );
            let choices = discover_composio_calendar_sources(sources_f.port.as_ref(), &signal(), None).await.unwrap();
            let events_f = validated_read_fixture(
                simple_fixture({
                    let ending = ending_source;
                    move |request| {
                        let page = if let ComposioCalendarRead::ListEvents { page_token: Some(_), .. } = request {
                            merge(json!({ "items": [event("one", json!({}))] }), ending.clone())
                        } else {
                            json!({ "items": [], "nextPageToken": "event-page==" })
                        };
                        represent_page(page, wrapped)
                    }
                }),
                wrapped,
            );
            let result = read_watch(&events_f, None, NOW).await.unwrap();
            let source_tokens: Vec<Option<String>> = sources_f
                .calls
                .lock()
                .unwrap()
                .iter()
                .map(|request| match request {
                    ComposioCalendarRead::ListCalendars { page_token, .. } => page_token.clone(),
                    _ => Some("wrong".to_owned()),
                })
                .collect();
            assert_eq!(source_tokens, vec![None, Some("source-page==".to_owned())]);
            let event_tokens: Vec<Option<String>> = events_f
                .calls
                .lock()
                .unwrap()
                .iter()
                .map(|request| match request {
                    ComposioCalendarRead::ListEvents { page_token, .. } => page_token.clone(),
                    _ => Some("wrong".to_owned()),
                })
                .collect();
            assert_eq!(event_tokens, vec![None, Some("event-page==".to_owned())]);
            results.push(json!({
                "choices": aiden_json::to_value(&choices).unwrap(),
                "items": aiden_json::to_value(&result.items).unwrap(),
                "changes": format!("{:?}", result.changes),
                "baseline": aiden_json::to_value(&result.baseline).unwrap()
            }));
        }
        assert_eq!(results[0], results[1]);
        let empty = validated_read_fixture(
            simple_fixture(move |_| {
                let page = json!({ "items": [], "next_page_token": null });
                represent_page(page, wrapped)
            }),
            wrapped,
        );
        assert!(read_watch(&empty, None, NOW).await.unwrap().items.is_empty());
        assert_eq!(empty.calls.lock().unwrap().len(), 1);
    }
}

fn represent_page(page: Value, wrapped: bool) -> Value {
    if wrapped { json!({ "successful": true, "data": page }) } else { page }
}

/// ts: null-end validation preserves conflicting cursors and partial/offload refusal in the original reply
#[tokio::test]
async fn null_end_validation_preserves_conflicting_cursors_and_partial_offload_refusal_in_the_original_reply() {
    for payload in [
        json!({ "items": [], "nextPageToken": null, "next_page_token": null }),
        json!({ "items": [], "nextPageToken": null, "truncated": true }),
        json!({ "items": [], "nextPageToken": null, "remote_file_info": { "path": "private-offload" } }),
        json!({ "items": [], "nextPageToken": null, "has_more": true }),
    ] {
        let f = validated_read_fixture(simple_fixture(move |_| json!({ "successful": true, "data": payload })), true);
        assert!(read_watch(&f, None, NOW).await.is_err());
        assert_eq!(f.calls.lock().unwrap().len(), 1);
    }
}

/// ts: recurrence identity survives rescheduling, ordering and restart without a second entry
#[tokio::test]
async fn recurrence_identity_survives_rescheduling_ordering_and_restart_without_a_second_entry() {
    let recurring = |overrides: Value| {
        event(
            "instance",
            merge(
                json!({ "recurringEventId": "series", "originalStartTime": { "dateTime": "2026-11-03T15:30:00Z" } }),
                overrides,
            ),
        )
    };
    let first = read_watch(
        &simple_fixture({
            let recurring = recurring.clone();
            move |_| json!({ "items": [recurring(json!({}))] })
        }),
        None,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(first.changes.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), vec!["entered"]);
    let saved_value = aiden_json::to_value(&first.baseline).unwrap();
    let parsed = aiden_json::parse(&aiden_json::to_string(&saved_value)).unwrap();
    let saved = parse_composio_calendar_baseline(&parsed).unwrap();
    let rescheduled = read_watch(
        &simple_fixture({
            let recurring = recurring.clone();
            move |_| {
                json!({ "items": [recurring(json!({
            "start": { "dateTime": "2026-11-03T15:40:00Z" },
            "end": { "dateTime": "2026-11-03T15:55:00Z" }
        }))] })
            }
        }),
        Some(&saved),
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(rescheduled.items[0].id, first.items[0].id);
    assert_eq!(rescheduled.changes.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), vec!["updated"]);
    let unchanged = read_watch(
        &simple_fixture({
            let recurring = recurring.clone();
            move |_| {
                json!({ "items": [recurring(json!({
            "start": { "dateTime": "2026-11-03T10:40:00-05:00" },
            "end": { "dateTime": "2026-11-03T10:55:00-05:00" },
            "updated": "cosmetic fetch field"
        }))] })
            }
        }),
        Some(&rescheduled.baseline),
        NOW,
    )
    .await
    .unwrap();
    assert!(unchanged.changes.is_empty());
}

/// ts: missing future event is fetched by exact saved event ID; movement outside window is one update
#[tokio::test]
async fn missing_future_event_is_fetched_by_exact_saved_event_id_movement_outside_window_is_one_update() {
    let first =
        read_watch(&simple_fixture(|_| json!({ "items": [event("one", json!({}))] })), None, NOW).await.unwrap();
    let f = simple_fixture(|request| match request {
        ComposioCalendarRead::ListEvents { .. } => json!({ "items": [] }),
        _ => event(
            "one",
            json!({
                "start": { "dateTime": "2026-11-03T20:00:00Z" },
                "end": { "dateTime": "2026-11-03T20:30:00Z" }
            }),
        ),
    });
    let moved = read_watch(&f, Some(&first.baseline), NOW).await.unwrap();
    assert_eq!(kinds(&f.calls), vec!["listEvents", "getEvent"]);
    let calls = f.calls.lock().unwrap().clone();
    assert_eq!(
        calls[1],
        ComposioCalendarRead::GetEvent {
            account_id: ACCOUNT.to_owned(),
            calendar_id: CAL.to_owned(),
            event_id: "one".to_owned(),
            timezone: "America/New_York".to_owned()
        }
    );
    assert_eq!(moved.changes.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), vec!["updated"]);
    assert_eq!(moved.items[0].id, first.items[0].id);
    let again = read_watch(&f, Some(&moved.baseline), NOW).await.unwrap();
    assert!(again.changes.is_empty());
    let cancelled = read_watch(
        &simple_fixture(|request| match request {
            ComposioCalendarRead::ListEvents { .. } => json!({ "items": [] }),
            _ => json!({ "id": "one", "status": "cancelled" }),
        }),
        Some(&moved.baseline),
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(cancelled.changes.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), vec!["cancelled"]);
    let no_repeat =
        read_watch(&simple_fixture(|_| json!({ "items": [] })), Some(&cancelled.baseline), NOW).await.unwrap();
    assert!(no_repeat.changes.is_empty());
}

/// ts: minimal recurring cancellation uses original occurrence or saved event ID, never disappearance
#[tokio::test]
async fn minimal_recurring_cancellation_uses_original_occurrence_or_saved_event_id_never_disappearance() {
    let first = read_watch(
        &simple_fixture(|_| {
            json!({ "items": [event("instance", json!({
            "recurringEventId": "series",
            "originalStartTime": { "dateTime": "2026-11-03T15:30:00Z" }
        }))] })
        }),
        None,
        NOW,
    )
    .await
    .unwrap();
    for cancelled in [
        json!({ "id": "instance", "status": "cancelled" }),
        json!({ "id": "instance", "status": "cancelled", "recurringEventId": "series", "originalStartTime": { "dateTime": "2026-11-03T15:30:00Z" } }),
    ] {
        let actual = read_watch(&simple_fixture(move |_| json!({ "items": [cancelled] })), Some(&first.baseline), NOW)
            .await
            .unwrap();
        assert_eq!(actual.changes.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), vec!["cancelled"]);
        assert_eq!(actual.items[0].id, first.items[0].id);
    }
    let unknown =
        read_watch(&simple_fixture(|_| json!({ "items": [{ "id": "unobserved", "status": "cancelled" }] })), None, NOW)
            .await
            .unwrap();
    assert!(unknown.changes.is_empty());
    let failed = fixture(
        Arc::new(|request| {
            Box::pin(async move {
                if let ComposioCalendarRead::GetEvent { .. } = request {
                    Err("404 or account revoked".to_owned())
                } else {
                    Ok(json!({ "items": [] }))
                }
            })
        }),
        None,
    );
    let frozen = aiden_json::to_string(&aiden_json::to_value(&first.baseline).unwrap());
    assert!(read_watch(&failed, Some(&first.baseline), NOW).await.is_err());
    assert_eq!(aiden_json::to_string(&aiden_json::to_value(&first.baseline).unwrap()), frozen);
}

/// ts: malformed, repeated and incomplete results never become a partial baseline
#[tokio::test]
async fn malformed_repeated_and_incomplete_results_never_become_a_partial_baseline() {
    let cases = vec![
        json!({ "items": [event("duplicate", json!({})), event("duplicate", json!({}))] }),
        json!({ "items": [event("one", json!({ "start": { "dateTime": "2026-02-30T15:00:00Z" } }))] }),
        json!({ "items": [event("one", json!({ "start": { "dateTime": "2026-11-03T15:00:00" } }))] }),
        json!({ "items": [event("one", json!({ "recurringEventId": "series" }))] }),
        json!({ "items": [event("one", json!({ "status": "unknown" }))] }),
        json!({ "items": [event("one", json!({ "location": { "executable": "bad" } }))] }),
        json!({ "items": [], "remote_file_info": { "path": "not-a-page" } }),
        json!({ "items": [], "nextPageToken": "one", "next_page_token": "two" }),
        json!({ "items": [], "truncated": true }),
        json!({ "nextPageToken": "one" }),
    ];
    for response in cases {
        let f = simple_fixture(move |_| response.clone());
        assert!(read_watch(&f, None, NOW).await.is_err());
    }
    let loop_f = validated_read_fixture(simple_fixture(|_| json!({ "items": [], "nextPageToken": "again" })), false);
    assert!(read_watch(&loop_f, None, NOW).await.is_err());
    assert_eq!(loop_f.calls.lock().unwrap().len(), 2);
    let cursor = Arc::new(Mutex::new(0usize));
    let fifth = validated_read_fixture(
        simple_fixture({
            let cursor = cursor.clone();
            move |_| {
                let mut cursor = cursor.lock().unwrap();
                *cursor += 1;
                json!({ "items": [], "nextPageToken": format!("page-{cursor}") })
            }
        }),
        false,
    );
    assert!(read_watch(&fifth, None, NOW).await.is_err());
    assert_eq!(fifth.calls.lock().unwrap().len(), 5);
}

/// ts: executor envelope requires one exact correlated success, with no partial/offloaded result
#[tokio::test]
async fn executor_envelope_requires_one_exact_correlated_success_with_no_partial_offloaded_result() {
    let changes: Vec<Box<dyn Fn(Value) -> Value + Send + Sync>> = vec![
        Box::new(|mut v| {
            v.as_object_mut().unwrap().insert("successful", Value::Bool(false));
            v
        }),
        Box::new(|mut v| {
            *v.as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("total_count")
                .unwrap() = Value::from(2);
            v
        }),
        Box::new(|mut v| {
            *v.as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("success_count")
                .unwrap() = Value::from(0);
            v
        }),
        Box::new(|mut v| {
            *v.as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("error_count")
                .unwrap() = Value::from(1);
            v
        }),
        Box::new(|mut v| {
            let data = v.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            let results = data.get_mut("results").unwrap().as_array_mut().unwrap();
            results[0].as_object_mut().unwrap().insert("index", Value::from(1));
            v
        }),
        Box::new(|mut v| {
            let data = v.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            let results = data.get_mut("results").unwrap().as_array_mut().unwrap();
            results[0].as_object_mut().unwrap().insert("tool_slug", Value::from("GOOGLECALENDAR_EVENTS_GET"));
            v
        }),
        Box::new(|mut v| {
            let data = v.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            let results = data.get_mut("results").unwrap().as_array_mut().unwrap();
            let first = results[0].clone();
            results.push(first);
            v
        }),
        Box::new(|mut v| {
            let data = v.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            data.insert("remote_file_info", json!({ "path": "/private/data" }));
            v
        }),
        Box::new(|mut v| {
            let data = v.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            let results = data.get_mut("results").unwrap().as_array_mut().unwrap();
            results[0].as_object_mut().unwrap().insert("error", Value::from("account not found"));
            v
        }),
        Box::new(|mut v| {
            let data = v.as_object_mut().unwrap().get_mut("data").unwrap().as_object_mut().unwrap();
            data.insert("nextPageToken", Value::from("partial executor result"));
            v
        }),
    ];
    for mutate in changes {
        let calls = Arc::new(AtomicUsize::new(0));
        let mutate = Arc::new(mutate);
        let port = listen_only(
            async_respond({
                let mutate = mutate.clone();
                move |read| {
                    let result = executor(&read, json!({ "items": [event("one", json!({}))] }));
                    Ok(mutate(result))
                }
            }),
            calls.clone(),
        );
        let result =
            read_composio_calendar_watch(&source(), &condition(), None, port.as_ref(), NOW, &signal(), None).await;
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

/// ts: complete MCP/nested action representations agree, conflicting JSON and malformed data reject
#[tokio::test]
async fn complete_mcp_nested_action_representations_agree_conflicting_json_and_malformed_data_reject() {
    for form in ["text", "structured", "structured-empty", "nested"] {
        let calls = Arc::new(AtomicUsize::new(0));
        let port = listen_only(
            async_respond(move |request| {
                let result = if form == "nested" {
                    executor(&request, json!({ "successful": true, "data": { "items": [event("one", json!({}))] } }))
                } else {
                    executor(&request, json!({ "items": [event("one", json!({}))] }))
                };
                Ok(match form {
                    "text" => json!({ "content": [{ "type": "text", "text": aiden_json::to_string(&result) }] }),
                    "structured" => json!({ "structuredContent": result }),
                    "structured-empty" => json!({ "content": [], "structuredContent": result }),
                    _ => result,
                })
            }),
            calls,
        );
        let result = read_composio_calendar_watch(&source(), &condition(), None, port.as_ref(), NOW, &signal(), None)
            .await
            .unwrap();
        assert_eq!(result.items[0].event_id, "one");
    }
    for bad in [
        json!({ "isError": true }),
        json!({ "content": [] }),
        json!({ "content": [{ "type": "text", "text": "{}" }], "structuredContent": { "disagree": true } }),
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let port = listen_only(async_respond(move |_| Ok(bad.clone())), calls);
        assert!(
            read_composio_calendar_watch(&source(), &condition(), None, port.as_ref(), NOW, &signal(), None)
                .await
                .is_err()
        );
    }
}

/// ts: revocation after a read and pause during a page fence prevent later I/O/publication
#[tokio::test]
async fn revocation_after_a_read_and_pause_during_a_page_fence_prevent_later_io_publication() {
    let current = Arc::new(Mutex::new(true));
    let current_for_responder = current.clone();
    let current_for_guard = current.clone();
    let f = fixture(
        respond_sync(move |_| {
            *current_for_responder.lock().unwrap() = false;
            json!({ "items": [event("one", json!({}))], "nextPageToken": "more" })
        }),
        Some(Arc::new(move |_read, _signal| {
            let current = current_for_guard.clone();
            Box::pin(async move { if !*current.lock().unwrap() { Err("paused".to_owned()) } else { Ok(()) } })
        })),
    );
    assert!(read_watch(&f, None, NOW).await.is_err());
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    let controller = signal();
    let release = Arc::new(Semaphore::new(0));
    let started = Arc::new(Semaphore::new(0));
    let slow = fixture(
        Arc::new({
            let release = release.clone();
            let started = started.clone();
            move |_read| {
                let release = release.clone();
                let started = started.clone();
                Box::pin(async move {
                    started.add_permits(1);
                    release.acquire().await.unwrap().forget();
                    Ok(json!({ "items": [], "nextPageToken": "more" }))
                })
            }
        }),
        None,
    );
    let source_value = source();
    let condition_value = condition();
    let pending =
        read_composio_calendar_watch(&source_value, &condition_value, None, slow.port.as_ref(), NOW, &controller, None);
    tokio::pin!(pending);
    let started_fut = async { started.acquire().await.unwrap().forget() };
    tokio::pin!(started_fut);
    tokio::select! {
        _ = &mut started_fut => {},
        result = &mut pending => panic!("read finished before hold: {:?}", result),
    }
    controller.abort("cancelled");
    let result = tokio::select! {
        result = &mut pending => result,
        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("read did not cancel"),
    };
    assert!(result.is_err());
    release.add_permits(1);
    tokio::task::yield_now().await;
    assert_eq!(slow.calls.lock().unwrap().len(), 1);
}

use tokio::sync::Semaphore;

/// ts: whole deadline includes noncooperative admission and late completion cannot start a read
#[tokio::test]
async fn whole_deadline_includes_noncooperative_admission_and_late_completion_cannot_start_a_read() {
    let release = Arc::new(Semaphore::new(0));
    let f = fixture(
        respond_sync(|_| json!({ "items": [] })),
        Some(Arc::new({
            let release = release.clone();
            move |_read, _signal| {
                let release = release.clone();
                Box::pin(async move {
                    release.acquire().await.unwrap().forget();
                    Ok(())
                })
            }
        })),
    );
    let error = read_composio_calendar_watch(&source(), &condition(), None, f.port.as_ref(), NOW, &signal(), Some(10))
        .await
        .unwrap_err();
    assert!(error.contains("timed out"), "{error}");
    assert_eq!(f.calls.lock().unwrap().len(), 0);
    release.add_permits(1);
    tokio::task::yield_now().await;
    assert_eq!(f.calls.lock().unwrap().len(), 0);
}

/// ts: invalid saved source/history and excessive missing-future work refuse before GET
#[tokio::test]
async fn invalid_saved_source_history_and_excessive_missing_future_work_refuse_before_get() {
    let first = read_watch(
        &simple_fixture(|_| {
            json!({ "items": (0..17).map(|index| event(&format!("event-{index}"), json!({}))).collect::<Vec<_>>() })
        }),
        None,
        NOW,
    )
    .await
    .unwrap();
    let f = simple_fixture(|_| json!({ "items": [] }));
    let before = aiden_json::to_string(&aiden_json::to_value(&first.baseline).unwrap());
    let error = read_watch(&f, Some(&first.baseline), NOW).await.unwrap_err();
    assert!(error.contains("Too many changed"), "{error}");
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    assert_eq!(aiden_json::to_string(&aiden_json::to_value(&first.baseline).unwrap()), before);
    let mut other_account = first.baseline.clone();
    other_account.account_id = "other-account".to_owned();
    let mut newer = first.baseline.clone();
    newer.version = 2;
    let mut forged = first.baseline.clone();
    forged.items.truncate(1);
    forged.items[0].event_id = "forged-event".to_owned();
    for corrupt in [other_account, newer, forged] {
        let untouched = simple_fixture(|_| json!({ "items": [] }));
        let error = read_watch(&untouched, Some(&corrupt), NOW).await.unwrap_err();
        assert_eq!(error, "The Calendar history belongs to a different or invalid source.");
        assert_eq!(untouched.calls.lock().unwrap().len(), 0);
    }
}

/// ts: per-reply and aggregate byte bounds include JSON escaping
#[tokio::test]
async fn per_reply_and_aggregate_byte_bounds_include_json_escaping() {
    let oversized = simple_fixture(|_| json!({ "items": [], "unused": "\u{1}".repeat(50_000) }));
    let error = read_watch(&oversized, None, NOW).await.unwrap_err();
    assert!(error.contains("excessive"), "{error}");
    let count = Arc::new(Mutex::new(0usize));
    let aggregate = simple_fixture({
        let count = count.clone();
        move |_| {
            let mut value = json!({ "items": [], "unused": "x".repeat(220_000) });
            let mut c = count.lock().unwrap();
            *c += 1;
            if *c < 5 {
                value.as_object_mut().unwrap().insert("nextPageToken", Value::from(format!("page-{c}")));
            }
            value
        }
    });
    let error = read_watch(&aggregate, None, NOW).await.unwrap_err();
    assert!(error.contains("response budget"), "{error}");
    assert_eq!(aggregate.calls.lock().unwrap().len(), 5);
}

/// ts: fifth complete page returns all 250 events; a duplicate recurrence across IDs is refused
#[tokio::test]
async fn fifth_complete_page_returns_all_250_events_a_duplicate_recurrence_across_ids_is_refused() {
    let page = Arc::new(Mutex::new(0usize));
    let f = validated_read_fixture(
        simple_fixture({
            let page = page.clone();
            move |_| {
                let mut page = page.lock().unwrap();
                let index = *page;
                *page += 1;
                json!({
                    "items": (0..50).map(|item| event(&format!("{index}-{item}"), json!({}))).collect::<Vec<_>>(),
                    "nextPageToken": if index < 4 { Some(format!("page-{}", index + 1)) } else { None::<String> }
                })
            }
        }),
        false,
    );
    let result = read_watch(&f, None, NOW).await.unwrap();
    assert_eq!(result.items.len(), 250);
    assert_eq!(result.changes.len(), 250);
    assert_eq!(f.calls.lock().unwrap().len(), 5);
    let repeated = simple_fixture(|_| {
        let items: Vec<Value> = ["first", "second"]
            .into_iter()
            .map(|id| {
                event(
                    id,
                    json!({
                        "recurringEventId": "same-series",
                        "originalStartTime": { "dateTime": "2026-11-03T15:30:00Z" }
                    }),
                )
            })
            .collect();
        json!({ "items": items })
    });
    let error = read_watch(&repeated, None, NOW).await.unwrap_err();
    assert!(error.contains("repeated an occurrence"), "{error}");
}

/// ts: GET must return the exact event/occurrence and cannot substitute another account result
#[tokio::test]
async fn get_must_return_the_exact_event_occurrence_and_cannot_substitute_another_account_result() {
    let first = read_watch(
        &simple_fixture(|_| {
            json!({ "items": [event("instance", json!({
            "recurringEventId": "series",
            "originalStartTime": { "dateTime": "2026-11-03T15:30:00Z" }
        }))] })
        }),
        None,
        NOW,
    )
    .await
    .unwrap();
    let replacements = vec![
        event("different", json!({})),
        event("instance", json!({})),
        event(
            "instance",
            json!({
                "recurringEventId": "series",
                "originalStartTime": { "dateTime": "2026-11-03T15:40:00Z" }
            }),
        ),
    ];
    for replacement in replacements {
        let f = simple_fixture(move |request| match request {
            ComposioCalendarRead::ListEvents { .. } => json!({ "items": [] }),
            _ => replacement.clone(),
        });
        assert!(read_watch(&f, Some(&first.baseline), NOW).await.is_err());
        assert_eq!(f.calls.lock().unwrap().len(), 2);
    }
}

/// ts: ordinary elapsed events and history pruning do not wake or GET
#[tokio::test]
async fn ordinary_elapsed_events_and_history_pruning_do_not_wake_or_get() {
    let first =
        read_watch(&simple_fixture(|_| json!({ "items": [event("one", json!({}))] })), None, NOW).await.unwrap();
    let f = simple_fixture(|_| json!({ "items": [] }));
    let later = read_watch(&f, Some(&first.baseline), NOW + 2 * 86_400_000).await.unwrap();
    assert!(later.changes.is_empty());
    assert!(later.baseline.items.is_empty());
    assert_eq!(f.calls.lock().unwrap().len(), 1);
}

/// ts: history capacity refuses a complete new snapshot instead of evicting future occurrence identities
#[tokio::test]
async fn history_capacity_refuses_a_complete_new_snapshot_instead_of_evicting_future_occurrence_identities() {
    let mut baseline: Option<ComposioCalendarBaseline> = None;
    for batch in 0..8 {
        let page = Arc::new(Mutex::new(0usize));
        let f = simple_fixture({
            let page = page.clone();
            move |_| {
                let mut page = page.lock().unwrap();
                let index = *page;
                *page += 1;
                json!({
                    "items": (0..50).map(|item| event(&format!("{batch}-{index}-{item}"), json!({}))).collect::<Vec<_>>(),
                    "nextPageToken": if index < 4 { Some(format!("p-{index}")) } else { None::<String> }
                })
            }
        });
        baseline = Some(read_watch(&f, baseline.as_ref(), NOW).await.unwrap().baseline);
        let cancellation_page = Arc::new(Mutex::new(0usize));
        let cf = simple_fixture({
            let cancellation_page = cancellation_page.clone();
            move |_| {
                let mut page = cancellation_page.lock().unwrap();
                let index = *page;
                *page += 1;
                json!({
                    "items": (0..50).map(|item| json!({ "id": format!("{batch}-{index}-{item}"), "status": "cancelled" })).collect::<Vec<_>>(),
                    "nextPageToken": if index < 4 { Some(format!("p-{index}")) } else { None::<String> }
                })
            }
        });
        baseline = Some(read_watch(&cf, baseline.as_ref(), NOW).await.unwrap().baseline);
    }
    let baseline = baseline.unwrap();
    assert_eq!(baseline.items.len(), 2_000);
    let before = aiden_json::to_string(&aiden_json::to_value(&baseline).unwrap());
    let overflow = simple_fixture(|_| json!({ "items": [event("overflow", json!({}))] }));
    let error = read_watch(&overflow, Some(&baseline), NOW).await.unwrap_err();
    assert!(error.contains("too large"), "{error}");
    assert_eq!(aiden_json::to_string(&aiden_json::to_value(&baseline).unwrap()), before);
}

/// ts: discovery lifetime invalidation during Search prevents calendar metadata reads
#[tokio::test]
async fn discovery_lifetime_invalidation_during_search_prevents_calendar_metadata_reads() {
    let active = Arc::new(Mutex::new(true));
    // Wrap DiscoveryPort with an invalidation-aware discovery check and Search.
    struct LapsedDiscovery {
        inner: Arc<DiscoveryPort>,
        active: Arc<Mutex<bool>>,
    }
    #[async_trait]
    impl ComposioCalendarReadPort for LapsedDiscovery {
        async fn assert_current(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<(), String> {
            self.inner.assert_current(read, signal).await
        }
        async fn read(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<Value, String> {
            self.inner.read(read, signal).await
        }
    }
    #[async_trait]
    impl ComposioCalendarDiscoveryPort for LapsedDiscovery {
        async fn assert_discovery_current(&self, _signal: &AbortSignal) -> Result<(), String> {
            if !*self.active.lock().unwrap() { Err("document closed".to_owned()) } else { Ok(()) }
        }
        async fn current_accounts(&self, _signal: &AbortSignal) -> Result<Value, String> {
            *self.active.lock().unwrap() = false;
            Ok(default_search())
        }
    }
    let base = discovery();
    let port = LapsedDiscovery { inner: base.raw.clone(), active };
    let error = discover_composio_calendar_sources(&port, &signal(), None).await.unwrap_err();
    assert!(error.contains("document closed"), "{error}");
    assert_eq!(base.calls.lock().unwrap().len(), 0);
}

/// ts: blank optional metadata gets safe labels and all-day conversion stays unavailable
#[tokio::test]
async fn blank_optional_metadata_gets_safe_labels_and_all_day_conversion_stays_unavailable() {
    let d = discovery_with(
        default_search(),
        respond_sync(|_| json!({ "items": [{ "id": CAL, "summary": "   ", "accessRole": "reader" }] })),
    );
    let choices = discover_composio_calendar_sources(d.port.as_ref(), &signal(), None).await.unwrap();
    assert_eq!(choices[0].labels.resource_label, "Calendar");
    let first = read_watch(
        &simple_fixture(|_| json!({ "items": [event("one", json!({ "summary": "", "location": "" }))] })),
        None,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(first.items[0].title, "Untitled event");
    let conversion = simple_fixture(|request| match request {
        ComposioCalendarRead::ListEvents { .. } => json!({ "items": [] }),
        _ => event("one", json!({ "start": { "date": "2026-11-03" }, "end": { "date": "2026-11-04" } })),
    });
    let error = read_watch(&conversion, Some(&first.baseline), NOW).await.unwrap_err();
    assert!(error.contains("all-day"), "{error}");
}
