//! port-of: main/services/bot-routine-events/composio-calendar-host.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::composio_calendar_host::{
    ComposioCalendarHost, ComposioCalendarHostPorts, create_composio_calendar_host,
};
use aiden_bot_routine_events::composio_calendar_host_port::ComposioCalendarHostTransport;
use aiden_bot_routine_events::composio_calendar_transport::create_composio_calendar_transport;
use aiden_bot_routine_events::connector_operation::{
    BotConnectorMcpClientPort, ClientAction, ClientOutput, HostResult,
};
use aiden_bot_routine_events::connector_source_admission::{
    BotConnectorSourceAdmission, BotRuntimeAuthorityAdmission, composio_source_connection,
};
use aiden_bot_routine_events::connector_watch_composio::{
    ComposioCalendarCondition, ComposioCalendarRead, ComposioCalendarReadPort, ComposioCalendarSource,
    read_composio_calendar_watch,
};
use aiden_bot_routine_events::mcp_inventory::McpToolInventoryLimits;
use aiden_bot_routine_events::runtime_scope::{bot_connector_inventory_cache_only, bot_connector_inventory_server};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_bots::runtime_authority::BotRuntimeConnectionAuthority;
use aiden_json::{Value, json};
use aiden_mcp::server::McpServer;
use async_trait::async_trait;

use crate::support::{
    synthetic_calendar_executor, synthetic_calendar_metadata, synthetic_calendar_schemas, synthetic_calendar_search,
};

const SERVER: &str = "preset-composio";
const NOW: i64 = 1_793_718_000_000;
const ACCOUNT: &str = "ca_syntheticactive00001";
const CALENDAR: &str = "calendar@example.test";

struct Inner {
    allowed: AtomicBool,
    live: AtomicBool,
    installed: AtomicBool,
    releases: AtomicUsize,
    lists: AtomicUsize,
    source_admissions: AtomicUsize,
    selected: Mutex<Option<BotRuntimeConnectionAuthority>>,
    before: Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>,
    effects: Mutex<Vec<(String, Value)>>,
    /// The connector scope each call ran in: its server, and whether it may only use cached tools.
    call_scopes: Mutex<Vec<(Option<String>, bool)>>,
    authority: AbortSignal,
    grant: BotRuntimeConnectionAuthority,
}

fn current(inner: &Inner) -> Result<(), String> {
    if !inner.allowed.load(Ordering::SeqCst) || !inner.live.load(Ordering::SeqCst) {
        return Err("source/client revoked".to_owned());
    }
    Ok(())
}

fn run_before(inner: &Inner, name: &str) {
    let before = inner.before.lock().unwrap().clone();
    if let Some(before) = before {
        before(name);
    }
}

struct RawClient {
    inner: Arc<Inner>,
}

#[async_trait]
impl BotConnectorMcpClientPort for RawClient {
    async fn list(&self, _limits: Option<McpToolInventoryLimits>) -> Result<Vec<BotMcpRemoteTool>, String> {
        assert_eq!(bot_connector_inventory_server().as_deref(), Some(SERVER));
        assert!(
            !bot_connector_inventory_cache_only(),
            "only selected metadata renewal temporarily leaves cache-only assembly"
        );
        run_before(&self.inner, "tools/list");
        current(&self.inner)?;
        self.inner.lists.fetch_add(1, Ordering::SeqCst);
        Ok(synthetic_calendar_metadata())
    }

    async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        run_before(&self.inner, name);
        current(&self.inner)?;
        self.inner
            .call_scopes
            .lock()
            .unwrap()
            .push((bot_connector_inventory_server(), bot_connector_inventory_cache_only()));
        self.inner.effects.lock().unwrap().push((name.to_owned(), args.clone()));
        if name == "COMPOSIO_SEARCH_TOOLS" {
            return Ok(synthetic_calendar_search(&[ACCOUNT]));
        }
        if name == "COMPOSIO_GET_TOOL_SCHEMAS" {
            let include = args.get("include").cloned().unwrap_or(Value::Null);
            assert_eq!(include, json!(["input_schema", "output_schema"]));
            return Ok(synthetic_calendar_schemas());
        }
        assert_eq!(name, "COMPOSIO_MULTI_EXECUTE_TOOL");
        let tool = args
            .get("tools")
            .and_then(Value::as_array)
            .and_then(|tools| tools.first())
            .cloned()
            .ok_or_else(|| "missing tool".to_owned())?;
        assert_eq!(args.get("tools").and_then(Value::as_array).map(Vec::len), Some(1));
        assert_eq!(tool.get("account").and_then(Value::as_str), Some(ACCOUNT));
        assert_eq!(args.get("sync_response_to_workbench"), Some(&Value::Bool(false)));
        let slug = tool.get("tool_slug").and_then(Value::as_str).unwrap_or_default();
        let read = if slug.ends_with("LIST_CALENDARS") {
            ComposioCalendarRead::ListCalendars { account_id: ACCOUNT.to_owned(), page_token: None }
        } else {
            let parameters = tool.get("arguments").and_then(Value::as_object).cloned().unwrap_or_default();
            ComposioCalendarRead::ListEvents {
                account_id: ACCOUNT.to_owned(),
                calendar_id: parameters.get("calendarId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                time_min: parameters.get("timeMin").and_then(Value::as_str).unwrap_or_default().to_owned(),
                time_max: parameters.get("timeMax").and_then(Value::as_str).unwrap_or_default().to_owned(),
                timezone: parameters.get("timeZone").and_then(Value::as_str).unwrap_or_default().to_owned(),
                page_token: None,
            }
        };
        let response = if matches!(read, ComposioCalendarRead::ListCalendars { .. }) {
            json!({ "items": [{ "id": CALENDAR, "summary": "Planning", "accessRole": "reader" }] })
        } else {
            json!({
                "items": [{
                    "id": "event-one",
                    "status": "confirmed",
                    "summary": "Planning",
                    "start": { "dateTime": "2026-11-03T15:30:00Z" },
                    "end": { "dateTime": "2026-11-03T16:00:00Z" }
                }]
            })
        };
        Ok(synthetic_calendar_executor(&read, response, None))
    }
}

struct HostPorts {
    inner: Arc<Inner>,
}

impl ComposioCalendarHostPorts for HostPorts {
    fn transport(&self) -> Option<Arc<dyn ComposioCalendarHostTransport>> {
        if self.inner.installed.load(Ordering::SeqCst) { Some(create_composio_calendar_transport()) } else { None }
    }

    fn server(&self, server_id: String) -> BoxFuture<'static, HostResult<McpServer>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            current(&inner)?;
            Ok(McpServer { id: server_id, ..Default::default() })
        })
    }

    fn preflight(
        &self,
        _bot_id: String,
        _server: McpServer,
        _signal: AbortSignal,
    ) -> BoxFuture<'static, HostResult<()>> {
        let inner = self.inner.clone();
        Box::pin(async move { Ok(current(&inner)?) })
    }

    fn admit(
        &self,
        _bot_id: String,
        _server_id: String,
    ) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner.source_admissions.fetch_add(1, Ordering::SeqCst);
            current(&inner)?;
            let selected = inner.selected.lock().unwrap().clone();
            let revalidate_inner = inner.clone();
            let release_inner = inner.clone();
            let mut admission = BotConnectorSourceAdmission::new(inner.authority.clone())
                .with_connection(selected)
                .with_revalidate(move || {
                    let inner = revalidate_inner.clone();
                    Box::pin(async move { current(&inner) })
                })
                .with_release(move || {
                    release_inner.releases.fetch_add(1, Ordering::SeqCst);
                });
            admission.assert_current_fn = None;
            Ok(admission)
        })
    }

    fn connection(
        &self,
        admission: BotConnectorSourceAdmission,
        _server_id: String,
        _raw: Arc<dyn BotConnectorMcpClientPort>,
        _foreground: bool,
    ) -> BoxFuture<'static, HostResult<BotRuntimeConnectionAuthority>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            admission.revalidate_before_effect().await?;
            if let Some(selected) = &admission.selected_connection {
                assert_eq!(selected, &inner.grant);
            }
            Ok(inner.grant.clone())
        })
    }

    fn with_client(
        &self,
        _server: McpServer,
        _signal: AbortSignal,
        _foreground: bool,
        action: ClientAction,
    ) -> BoxFuture<'static, HostResult<ClientOutput>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            current(&inner)?;
            let raw: Arc<dyn BotConnectorMcpClientPort> = Arc::new(RawClient { inner: inner.clone() });
            action(raw).await
        })
    }

    fn is_paused(&self, _bot_id: String) -> BoxFuture<'static, HostResult<bool>> {
        Box::pin(async { Ok(false) })
    }

    fn now(&self) -> i64 {
        NOW
    }
}

struct Fixture {
    host: ComposioCalendarHost<HostPorts>,
    inner: Arc<Inner>,
}

impl Fixture {
    fn counts(&self) -> (usize, usize, usize) {
        (
            self.inner.releases.load(Ordering::SeqCst),
            self.inner.lists.load(Ordering::SeqCst),
            self.inner.source_admissions.load(Ordering::SeqCst),
        )
    }
    fn effects(&self) -> Vec<(String, Value)> {
        self.inner.effects.lock().unwrap().clone()
    }
    fn revoke(&self) {
        self.inner.allowed.store(false, Ordering::SeqCst);
        self.inner.authority.abort("source/client revoked");
    }
    fn close(&self) {
        self.inner.live.store(false, Ordering::SeqCst);
    }
    fn uninstall(&self) {
        self.inner.installed.store(false, Ordering::SeqCst);
    }
    fn select(&self) {
        *self.inner.selected.lock().unwrap() = Some(self.inner.grant.clone());
    }
    fn before(&self, callback: Arc<dyn Fn(&str) + Send + Sync>) {
        *self.inner.before.lock().unwrap() = Some(callback);
    }
}

fn fixture() -> Fixture {
    let inner = Arc::new(Inner {
        allowed: AtomicBool::new(true),
        live: AtomicBool::new(true),
        installed: AtomicBool::new(true),
        releases: AtomicUsize::new(0),
        lists: AtomicUsize::new(0),
        source_admissions: AtomicUsize::new(0),
        selected: Mutex::new(None),
        before: Mutex::new(None),
        effects: Mutex::new(Vec::new()),
        call_scopes: Mutex::new(Vec::new()),
        authority: AbortSignal::new(),
        grant: composio_source_connection(SERVER, &"a".repeat(64)).unwrap(),
    });
    let host = create_composio_calendar_host(HostPorts { inner: inner.clone() });
    Fixture { host, inner }
}

fn noop_assert() -> aiden_bot_routine_events::runtime_scope::CheckFn {
    Arc::new(|| Box::pin(async { Ok(()) }))
}

fn signal() -> AbortSignal {
    AbortSignal::new()
}

/// ts: Calendar has no source discovery, metadata or reads until the verified host transport is installed
#[tokio::test]
async fn calendar_has_no_source_discovery_metadata_or_reads_until_the_verified_host_transport_is_installed() {
    let f = fixture();
    f.uninstall();
    assert!(!f.host.available());
    let error = f.host.discover("bot", SERVER, signal(), noop_assert()).await.unwrap_err();
    assert!(error.message.contains("await"), "{}", error.message);
    let (_, lists, admissions) = f.counts();
    assert_eq!(admissions, 0);
    assert_eq!(lists, 0);
    assert!(f.effects().is_empty());
}

/// ts: foreground source discovery and background polls share one service allowance, with no background Search
#[tokio::test]
async fn foreground_source_discovery_and_background_polls_share_one_service_allowance_with_no_background_search() {
    let f = fixture();
    f.select();
    let bindings = f.host.discover("bot", SERVER, signal(), noop_assert()).await.unwrap();
    assert!(!bindings.is_empty());
    let binding = bindings[0].clone();
    assert_eq!(binding.account_id, ACCOUNT);
    assert_eq!(binding.calendar_id, CALENDAR);
    assert_eq!(binding.tools.len(), 1);
    let prior = f.effects().len();
    f.inner.call_scopes.lock().unwrap().clear();
    let binding_for_read = binding.clone();
    let result = f
        .host
        .with_port(
            "bot",
            &binding,
            signal(),
            Box::new(move |port: Arc<dyn ComposioCalendarReadPort>| {
                let source = ComposioCalendarSource {
                    account_id: binding_for_read.account_id.clone(),
                    calendar_id: binding_for_read.calendar_id.clone(),
                    labels: binding_for_read.labels.clone(),
                };
                Box::pin(async move {
                    let condition =
                        ComposioCalendarCondition { look_ahead_minutes: 60, timezone: "America/New_York".to_owned() };
                    let watch = read_composio_calendar_watch(
                        &source,
                        &condition,
                        None,
                        port.as_ref(),
                        NOW,
                        &AbortSignal::new(),
                        None,
                    )
                    .await?;
                    Ok(json!({
                        "itemCount": watch.items.len(),
                        "changes": watch.changes.iter().map(|change| change.kind.clone()).collect::<Vec<_>>()
                    }))
                })
            }),
        )
        .await
        .unwrap();
    assert_eq!(result.get("itemCount").and_then(Value::as_i64), Some(1));
    assert_eq!(result.get("changes"), Some(&json!(["entered"])));
    let after = f.effects();
    assert!(!after[prior..].iter().any(|(name, _)| name == "COMPOSIO_SEARCH_TOOLS"));
    let slugs: Vec<String> = after[prior..]
        .iter()
        .filter(|(name, _)| name == "COMPOSIO_MULTI_EXECUTE_TOOL")
        .map(|(_, args)| {
            args.get("tools")
                .and_then(Value::as_array)
                .and_then(|tools| tools.first())
                .and_then(|tool| tool.get("tool_slug"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert_eq!(slugs, vec!["GOOGLECALENDAR_EVENTS_LIST".to_owned()]);
    let scopes = f.inner.call_scopes.lock().unwrap().clone();
    assert!(!scopes.is_empty());
    assert!(
        scopes.iter().all(|scope| *scope == (Some(SERVER.to_owned()), true)),
        "a background read stays on its connector and uses cached tools only"
    );
    let (releases, _, _) = f.counts();
    assert_eq!(releases, 2);
    assert_eq!(bot_connector_inventory_server(), None);
}

/// ts: current source/client changes at metadata, schema and actual send boundaries stop all later effects
#[tokio::test]
async fn current_source_client_changes_at_metadata_schema_and_actual_send_boundaries_stop_all_later_effects() {
    for boundary in ["tools/list", "COMPOSIO_GET_TOOL_SCHEMAS", "COMPOSIO_MULTI_EXECUTE_TOOL"] {
        let f = fixture();
        let bindings = f.host.discover("bot", SERVER, signal(), noop_assert()).await.unwrap();
        let binding = bindings[0].clone();
        let start = f.effects().len();
        let inner = f.inner.clone();
        let boundary_owned = boundary.to_owned();
        f.before(Arc::new(move |name| {
            if name == boundary_owned {
                inner.allowed.store(false, Ordering::SeqCst);
                inner.authority.abort("source/client revoked");
            }
        }));
        let binding_for_read = binding.clone();
        let result = f
            .host
            .with_port(
                "bot",
                &binding,
                signal(),
                Box::new(move |port: Arc<dyn ComposioCalendarReadPort>| {
                    let source = ComposioCalendarSource {
                        account_id: binding_for_read.account_id.clone(),
                        calendar_id: binding_for_read.calendar_id.clone(),
                        labels: binding_for_read.labels.clone(),
                    };
                    Box::pin(async move {
                        let condition =
                            ComposioCalendarCondition { look_ahead_minutes: 60, timezone: "UTC".to_owned() };
                        read_composio_calendar_watch(
                            &source,
                            &condition,
                            None,
                            port.as_ref(),
                            NOW,
                            &AbortSignal::new(),
                            None,
                        )
                        .await
                        .map(|_| ())
                    })
                }),
            )
            .await;
        assert!(result.is_err(), "{boundary}");
        let after = f.effects();
        assert!(!after[start..].iter().any(|(name, _)| name == "COMPOSIO_MULTI_EXECUTE_TOOL"));
        let (releases, _, _) = f.counts();
        assert_eq!(releases, 2, "{boundary}");
    }
}

/// ts: queued source revalidation borrows the actual task grant and refuses recipient/current binding drift
#[tokio::test]
async fn queued_source_revalidation_borrows_the_actual_task_grant_and_refuses_recipient_current_binding_drift() {
    let f = fixture();
    let bindings = f.host.discover("bot", SERVER, signal(), noop_assert()).await.unwrap();
    let binding = bindings[0].clone();
    let validations = Arc::new(AtomicUsize::new(0));
    let release_called = Arc::new(AtomicUsize::new(0));
    let task = BotRuntimeAuthorityAdmission::new(vec![f.inner.grant.clone()], signal())
        .with_revalidate({
            let validations = validations.clone();
            move || {
                validations.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            }
        })
        .with_release({
            let release_called = release_called.clone();
            move || {
                release_called.fetch_add(1, Ordering::SeqCst);
            }
        });
    let (_, _, before_admissions) = f.counts();
    f.host.validate("bot", &binding, signal(), Some(task.clone())).await.unwrap();
    let (_, _, after_admissions) = f.counts();
    assert_eq!(after_admissions, before_admissions);
    assert!(validations.load(Ordering::SeqCst) > 1);
    assert_eq!(release_called.load(Ordering::SeqCst), 0);
    let mut wrong = binding.clone();
    wrong.calendar_id = "other@example.test".to_owned();
    let result = f
        .host
        .with_port(
            "bot",
            &wrong,
            signal(),
            Box::new(move |port: Arc<dyn ComposioCalendarReadPort>| {
                Box::pin(async move {
                    port.read(
                        &ComposioCalendarRead::ListEvents {
                            account_id: ACCOUNT.to_owned(),
                            calendar_id: CALENDAR.to_owned(),
                            time_min: "2026-11-03T15:00:00.000Z".to_owned(),
                            time_max: "2026-11-03T15:01:00.000Z".to_owned(),
                            timezone: "UTC".to_owned(),
                            page_token: None,
                        },
                        &signal(),
                    )
                    .await
                })
            }),
        )
        .await;
    let error = match result {
        Err(error) => error.message,
        Ok(_) => panic!("expected binding drift failure"),
    };
    assert!(error.contains("cannot change"), "{error}");
    let empty = BotRuntimeAuthorityAdmission::new(Vec::new(), signal());
    let error = f.host.validate("recipient", &binding, signal(), Some(empty)).await.unwrap_err();
    assert!(error.message.contains("no current allowance"), "{}", error.message);
    f.close();
    assert!(f.host.validate("bot", &binding, signal(), Some(task)).await.is_err());
}

/// ts: Calendar save authorization retains the same source lease through the caller's publication boundary
#[tokio::test]
async fn calendar_save_authorization_retains_the_same_source_lease_through_the_callers_publication_boundary() {
    let f = fixture();
    let bindings = f.host.discover("bot", SERVER, signal(), noop_assert()).await.unwrap();
    let binding = bindings[0].clone();
    let before = f.counts();
    let held = f.host.authorize("bot", &binding, signal()).await.unwrap();
    let after = f.counts();
    assert_eq!(after.2, before.2 + 1);
    assert_eq!(after.0, before.0);
    f.revoke();
    assert!(held.signal.is_aborted());
    assert!(held.revalidate_before_effect().await.is_err());
    held.release();
    assert_eq!(f.counts().0, before.0 + 1);
}
