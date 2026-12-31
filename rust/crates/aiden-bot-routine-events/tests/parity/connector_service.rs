//! port-of: main/services/bot-routine-events/connector-service.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::health::{BotRoutineFailure, BotRoutineFailureKind};
use aiden_bots::issues::store::bot_session_directory;
use aiden_bots::mcp_inventory::{
    BotMcpIncarnationRow, BotMcpInventoryDeps, BotMcpRemoteTool, BotMcpScopeCache, resolve_bot_mcp_inventory,
};
use aiden_bots::runtime_authority::{BotRuntimeConnectionAuthority, BotRuntimeMcpToolAuthority};
use aiden_bots::scheduled_routines::ScheduledRun;
use aiden_json::{JsString, Value, json, to_value};
use aiden_mcp::server::McpServer;
use aiden_schedule::connector_trigger::ConnectorWatchItem;
use aiden_schedule::trigger::{ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels};
use async_trait::async_trait;
use tempfile::TempDir;

use aiden_bot_routine_events::after_run::{EventRoutineAfterRunPorts, event_routine_after_run};
use aiden_bot_routine_events::composio_calendar_contract::verify_calendar_contract;
use aiden_bot_routine_events::connector_service::{
    BotConnectorWatchError, BotConnectorWatchErrorCode, BotConnectorWatchService, BotConnectorWatchServicePorts,
    BotConnectorWatchView, ConnectorDiscoveryOutput, ConnectorWatchReading, PortAction,
    create_bot_connector_watch_service,
};
use aiden_bot_routine_events::connector_source_admission::{BotConnectorSourceAdmission, composio_source_connection};
use aiden_bot_routine_events::connector_types::{
    BotConnectorWatchBaseline, BotConnectorWatchBinding, ComposioCalendarWatchBinding, ImcpMailWatchBinding,
};
use aiden_bot_routine_events::connector_watch_composio::{ComposioCalendarRead, ComposioCalendarReadPort};
use aiden_bot_routine_events::connector_watch_imcp::{ImcpWatchPort, ImcpWatchTool};
use aiden_bot_routine_events::dispatcher::{
    BotRoutineEvent, BotRoutineEventDispatcherDependencies, BotRoutineEventOutcome, DispatchedRunEvent, EventEmitPort,
    TimerHandle, create_bot_routine_event_dispatcher,
};
use aiden_bot_routine_events::runner::{
    BotEventRunnerDependencies, create_bot_event_runner, create_event_model_ownership_ports, event_routine_task,
};
use aiden_bot_routine_events::runtime_scope::{
    bot_connector_execution_restriction, bot_connector_inventory_server, run_blocking_scoped, run_inventory_scope,
    run_restricted_scope,
};
use aiden_bot_routine_events::store::{
    BotEventRoutine, BotEventRoutineStore, BotEventRoutineStoreOptions, BotEventRoutineUpdateInput, BotWatchPending,
    BotWatchState, create_bot_event_routine_store,
};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture, sha256_bytes};
use aiden_bot_routine_events::watch::{BotWatchDependencies, BotWatchOutcome, BotWatches, create_bot_watches};
use aiden_bot_routine_events::watch_sources::BotWatchCheck;

use crate::support::{
    Gate, crash_after_save, is_crash_child, saved_then_hang, synthetic_calendar_executor, synthetic_calendar_metadata,
    synthetic_calendar_schemas,
};

const BOT: &str = "bot_test";

fn mail_binding() -> BotConnectorWatchBinding {
    BotConnectorWatchBinding {
        adapter: "imcp-mail-v1".to_owned(),
        server_id: "private-imcp-id".to_owned(),
        mailbox: Some("V10:12".to_owned()),
        account: Some("private-account-id".to_owned()),
        account_id: None,
        calendar_id: None,
        connection: BotRuntimeConnectionAuthority {
            source_id: "private-imcp-id".to_owned(),
            connection_fingerprint: "private-fingerprint".to_owned(),
            toolset_fingerprint: "private-toolset".to_owned(),
            exact_fingerprint: "private-exact".to_owned(),
            tools: vec![],
        },
        tools: vec![
            BotRuntimeMcpToolAuthority {
                name: "mail_mailboxes_list".to_owned(),
                tool_id: "one".to_owned(),
                effect: "read".to_owned(),
                input_schema_fingerprint: "schema-one".to_owned(),
                output_schema_fingerprint: "no-schema".to_owned(),
                effect_fingerprint: "read".to_owned(),
                exact_fingerprint: "exact-one".to_owned(),
            },
            BotRuntimeMcpToolAuthority {
                name: "mail_messages_search".to_owned(),
                tool_id: "two".to_owned(),
                effect: "read".to_owned(),
                input_schema_fingerprint: "schema-two".to_owned(),
                output_schema_fingerprint: "no-schema".to_owned(),
                effect_fingerprint: "read".to_owned(),
                exact_fingerprint: "exact-two".to_owned(),
            },
        ],
        labels: ScheduledTaskConnectorSourceLabels {
            provider_label: "iMCP Mail".to_owned(),
            account_label: "person@example.test".to_owned(),
            resource_label: "Inbox".to_owned(),
        },
        contract: None,
    }
}

fn calendar_binding() -> BotConnectorWatchBinding {
    let connection = composio_source_connection("preset-composio", &"a".repeat(64)).unwrap();
    let verified =
        verify_calendar_contract(&synthetic_calendar_metadata(), &synthetic_calendar_schemas(), None).unwrap();
    BotConnectorWatchBinding {
        adapter: "composio-calendar-v1".to_owned(),
        server_id: "preset-composio".to_owned(),
        mailbox: None,
        account: None,
        account_id: Some("ca_syntheticactive00001".to_owned()),
        calendar_id: Some("planning@example.test".to_owned()),
        tools: connection.tools.clone(),
        connection,
        labels: ScheduledTaskConnectorSourceLabels {
            provider_label: "Calendar".to_owned(),
            account_label: "Person".to_owned(),
            resource_label: "Planning".to_owned(),
        },
        contract: Some(verified.contract),
    }
}

fn mail_message(id: &str) -> Value {
    json!({
        "@id": id,
        "mailbox": "V10:12",
        "subject": format!("Project {id}"),
        "sender": { "email": "sender@example.test" },
        "dateReceived": "2026-11-03T14:00:00Z",
        "isRead": false
    })
}

fn mailbox_list() -> Value {
    json!({
        "@context": "https://schema.org",
        "@type": "ItemList",
        "itemListElement": [{ "@id": "V10:12", "account": { "@id": "private-account-id" } }]
    })
}

fn message_page(messages: Vec<Value>, indexed: usize, next_cursor: Value) -> Value {
    json!({
        "@context": "https://schema.org",
        "@type": "ItemList",
        "itemListElement": messages,
        "nextCursor": next_cursor,
        "localIndex": { "indexedMessageCount": indexed as i64, "syncStatus": "unknown" }
    })
}

fn nonce() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// `{ ...input, ...changes }`.
fn with(input: &Value, changes: Value) -> Value {
    let mut fields = input.as_object().unwrap().clone();
    for (key, value) in changes.as_object().unwrap().iter() {
        fields.insert(key.clone(), value.clone());
    }
    Value::Object(fields)
}

fn size(value: &impl serde::Serialize) -> usize {
    aiden_json::to_string(&to_value(value).unwrap()).len()
}

type MailCall = Arc<dyn Fn(ImcpWatchTool) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;

struct MailPort {
    allowed: Arc<AtomicBool>,
    call: MailCall,
}

#[async_trait]
impl ImcpWatchPort for MailPort {
    async fn assert_eligible(&self, _: ImcpWatchTool, signal: &AbortSignal) -> Result<(), String> {
        signal.check()?;
        if self.allowed.load(Ordering::SeqCst) { Ok(()) } else { Err("revoked".to_owned()) }
    }
    async fn call(&self, tool: ImcpWatchTool, _: Value, _: &AbortSignal) -> Result<Value, String> {
        (self.call)(tool).await
    }
}

struct CalendarPort(Arc<AtomicUsize>);

#[async_trait]
impl ComposioCalendarReadPort for CalendarPort {
    async fn assert_current(&self, _: &ComposioCalendarRead, _: &AbortSignal) -> Result<(), String> {
        Ok(())
    }
    async fn read(&self, read: &ComposioCalendarRead, _: &AbortSignal) -> Result<Value, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let upcoming = json!({ "items": [{
            "id": "first-upcoming",
            "status": "confirmed",
            "summary": "Planning",
            "start": { "dateTime": "2026-11-03T15:30:00Z" },
            "end": { "dateTime": "2026-11-03T16:00:00Z" }
        }] });
        Ok(synthetic_calendar_executor(read, upcoming, None))
    }
}

struct Emitter {
    events: Arc<Mutex<Vec<String>>>,
    failure: Arc<Mutex<Option<&'static str>>>,
}

#[async_trait]
impl EventEmitPort for Emitter {
    async fn emit(&self, _: &str, _: &str, event: BotRoutineEvent) -> Result<BotRoutineEventOutcome, String> {
        if let Some(failure) = *self.failure.lock().unwrap() {
            return Err(failure.to_owned());
        }
        self.events.lock().unwrap().push(event.event_id);
        Ok(BotRoutineEventOutcome::Queued)
    }
}

struct Fixture {
    _tmp: Option<TempDir>,
    root: PathBuf,
    now: Arc<AtomicI64>,
    allowed: Arc<AtomicBool>,
    exists: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    messages: Arc<Mutex<Vec<Value>>>,
    reads: Arc<AtomicUsize>,
    discoveries: Arc<AtomicUsize>,
    calendar_reads: Arc<AtomicUsize>,
    events: Arc<Mutex<Vec<String>>>,
    emit_failure: Arc<Mutex<Option<&'static str>>>,
    /// What a source discovery finds.
    found: Arc<Mutex<(Vec<BotConnectorWatchBinding>, Vec<String>)>>,
    store: BotEventRoutineStore,
    calendar: bool,
}

impl Fixture {
    fn new(calendar: bool) -> Self {
        let tmp = tempfile::Builder::new().prefix("aiden-connector-service-").tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        Self { _tmp: Some(tmp), ..Self::at(root, calendar) }
    }

    fn at(root: PathBuf, calendar: bool) -> Self {
        let now = Arc::new(AtomicI64::new(1_793_718_000_000));
        let found = if calendar {
            (vec![calendar_binding()], vec![])
        } else {
            (vec![mail_binding()], vec!["Calendar is gated.".to_owned()])
        };
        Self {
            _tmp: None,
            store: store_at(root.clone(), now.clone()),
            root,
            now,
            allowed: Arc::new(AtomicBool::new(true)),
            exists: Arc::new(AtomicBool::new(true)),
            paused: Arc::default(),
            messages: Arc::new(Mutex::new(vec![mail_message("first")])),
            reads: Arc::default(),
            discoveries: Arc::default(),
            calendar_reads: Arc::default(),
            events: Arc::default(),
            emit_failure: Arc::default(),
            found: Arc::new(Mutex::new(found)),
            calendar,
        }
    }

    fn ports(&self) -> BotConnectorWatchServicePorts {
        let (exists, paused, now) = (self.exists.clone(), self.paused.clone(), self.now.clone());
        let (found, discoveries) = (self.found.clone(), self.discoveries.clone());
        let (reads, messages) = (self.reads.clone(), self.messages.clone());
        let mail: MailCall = Arc::new(move |tool| {
            reads.fetch_add(1, Ordering::SeqCst);
            let reply = if tool == ImcpWatchTool::MailMailboxesList {
                mailbox_list()
            } else {
                let messages = messages.lock().unwrap().clone();
                let indexed = messages.len();
                message_page(messages, indexed, Value::Null)
            };
            Box::pin(async move { Ok(reply) })
        });
        let (calendar, calendar_reads) = (self.calendar, self.calendar_reads.clone());
        let allowed = self.allowed.clone();
        BotConnectorWatchServicePorts {
            store: self.store.clone(),
            supported: Arc::new(|| true),
            mail_available: calendar.then(|| Arc::new(|| false) as _),
            calendar_available: calendar.then(|| Arc::new(|| true) as _),
            known_bot: Arc::new(move |_| {
                let exists = exists.load(Ordering::SeqCst);
                Box::pin(async move { Ok(exists) })
            }),
            discover: Arc::new(move |_, _, _| {
                discoveries.fetch_add(1, Ordering::SeqCst);
                let (bindings, unavailable_reasons) = found.lock().unwrap().clone();
                Box::pin(async move { Ok(ConnectorDiscoveryOutput { bindings, unavailable_reasons }) })
            }),
            with_port: self.mail_port(mail),
            with_calendar_port: calendar.then(|| calendar_port(calendar_reads)),
            authorize: Arc::new(move |_, _, _| {
                let allowed = allowed.load(Ordering::SeqCst);
                Box::pin(async move {
                    if allowed {
                        Ok(BotConnectorSourceAdmission::new(AbortSignal::new()))
                    } else {
                        Err("revoked".to_owned().into())
                    }
                })
            }),
            dispatcher: self.emitter(),
            changed: Arc::new(|_| {}),
            is_paused: Arc::new(move |_| {
                let paused = paused.load(Ordering::SeqCst);
                Box::pin(async move { Ok(paused) })
            }),
            now: Arc::new(move || now.load(Ordering::SeqCst)),
            retain_source: None,
            with_bot_mutation: None,
        }
    }

    fn mail_port(&self, call: MailCall) -> WithMailPort {
        let allowed = self.allowed.clone();
        Arc::new(move |_, _, _, action| {
            let port: Arc<dyn ImcpWatchPort> = Arc::new(MailPort { allowed: allowed.clone(), call: call.clone() });
            Box::pin(async move { Ok(action(port).await?) })
        })
    }

    fn emitter(&self) -> Arc<dyn EventEmitPort> {
        Arc::new(Emitter { events: self.events.clone(), failure: self.emit_failure.clone() })
    }

    fn make(&self) -> BotConnectorWatchService {
        create_bot_connector_watch_service(self.ports())
    }

    fn pending_event_ids(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }

    async fn routine(&self) -> BotEventRoutine {
        self.store.list(BOT).await.unwrap().into_iter().next().unwrap()
    }

    async fn create(&self, service: &BotConnectorWatchService) -> (Value, BotConnectorWatchView) {
        let choice = service.discover_sources(BOT, None).await.unwrap().choices[0].id.clone();
        let input = if self.calendar {
            json!({
                "botId": BOT,
                "mutationId": nonce(),
                "sourceChoiceId": choice,
                "name": "Planning",
                "prompt": "Prepare for upcoming events.",
                "condition": { "kind": "calendar", "lookAheadMinutes": 60, "timezone": "America/New_York" },
                "everyMinutes": 15
            })
        } else {
            json!({
                "botId": BOT,
                "mutationId": nonce(),
                "sourceChoiceId": choice,
                "name": "Project mail",
                "prompt": "Summarize project updates.",
                "condition": { "kind": "email", "unreadOnly": false },
                "everyMinutes": 15
            })
        };
        let view = service.create(input.clone()).await.unwrap();
        (input, view)
    }

    fn watch_deps(&self, service: &BotConnectorWatchService) -> BotWatchDependencies {
        let (store, checking, authorizing) = (self.store.clone(), service.clone(), service.clone());
        let (paused, now) = (self.paused.clone(), self.now.clone());
        BotWatchDependencies {
            routines: Arc::new(move || {
                let store = store.clone();
                Box::pin(async move { store.all().await })
            }),
            store: self.store.clone(),
            check: Arc::new(move |routine, signal| {
                let service = checking.clone();
                Box::pin(async move { service.check(routine, signal).await })
            }),
            dispatcher: self.emitter(),
            authorize_dispatch: Some(Arc::new(move |routine| {
                let service = authorizing.clone();
                Box::pin(async move { service.authorize(routine).await })
            })),
            is_paused: Arc::new(move |_| {
                let paused = paused.load(Ordering::SeqCst);
                Box::pin(async move { paused })
            }),
            paused: Arc::new(|_, _| Box::pin(async { Ok(()) })),
            recovered: Arc::new(|_| Box::pin(async { Ok(()) })),
            checked: None,
            now: Arc::new(move || now.load(Ordering::SeqCst)),
            set_timer: Arc::new(|_, _| TimerHandle::new(|| {})),
            on_error: None,
        }
    }

    fn watches(&self, service: &BotConnectorWatchService) -> BotWatches {
        create_bot_watches(self.watch_deps(service))
    }
}

type WithCalendarPort = Arc<
    dyn Fn(
            String,
            ComposioCalendarWatchBinding,
            AbortSignal,
            PortAction<dyn ComposioCalendarReadPort, ConnectorWatchReading>,
        ) -> BoxFuture<'static, Result<ConnectorWatchReading, BotConnectorWatchError>>
        + Send
        + Sync,
>;

fn calendar_port(reads: Arc<AtomicUsize>) -> WithCalendarPort {
    Arc::new(move |_, _, _, action| {
        let port: Arc<dyn ComposioCalendarReadPort> = Arc::new(CalendarPort(reads.clone()));
        Box::pin(async move { Ok(action(port).await?) })
    })
}

type WithMailPort = Arc<
    dyn Fn(
            String,
            ImcpMailWatchBinding,
            AbortSignal,
            PortAction<dyn ImcpWatchPort, Vec<ConnectorWatchItem>>,
        ) -> BoxFuture<'static, Result<Vec<ConnectorWatchItem>, BotConnectorWatchError>>
        + Send
        + Sync,
>;

fn store_at(root: PathBuf, now: Arc<AtomicI64>) -> BotEventRoutineStore {
    store_with(Arc::new(move || root.clone()), now)
}

fn store_with(profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>, now: Arc<AtomicI64>) -> BotEventRoutineStore {
    create_bot_event_routine_store(BotEventRoutineStoreOptions {
        profile_dir,
        now: Some(Arc::new(move || now.load(Ordering::SeqCst))),
        url_watch_authority: None,
    })
}

/// Applies one synchronous change to a saved routine.
async fn edit(store: &BotEventRoutineStore, id: &str, change: impl FnOnce(&mut BotEventRoutine) + Send + 'static) {
    let changed = store.mutate(
        BOT,
        id,
        |mut routine, _| {
            change(&mut routine);
            Box::pin(async move { Ok((Some(routine), ())) })
        },
        None,
    );
    assert!(changed.await.unwrap().is_some());
}

fn finished(id: String, task_id: String, at: i64) -> ScheduledRun {
    ScheduledRun {
        id,
        task_id,
        chat_id: None,
        started_at: at,
        finished_at: at,
        routine_timing: None,
        result: "success".to_owned(),
        reason: None,
        output: "Done".to_owned(),
        error: None,
        failure: None,
        claim_check: None,
        fingerprint: None,
    }
}

fn watch_event(event_id: &str, payload: &str) -> DispatchedRunEvent {
    DispatchedRunEvent {
        event_id: event_id.to_owned(),
        source: "watch",
        payload: payload.to_owned(),
        retries: None,
        first_run: true,
    }
}

/// ts: list/startup never discover or read; explicit source options are opaque and create is stable across restart
#[tokio::test]
async fn list_startup_never_discover_or_read_and_create_is_stable_across_restart() {
    let f = Fixture::new(false);
    let service = f.make();
    assert!(service.list(BOT).await.unwrap().watches.is_empty());
    assert_eq!(f.reads.load(Ordering::SeqCst), 0);
    assert_eq!(f.discoveries.load(Ordering::SeqCst), 0);
    let (input, view) = f.create(&service).await;
    assert_eq!(Some(view.id.as_str()), input.get("mutationId").and_then(Value::as_str));
    assert_eq!(f.reads.load(Ordering::SeqCst), 0, "saving consent arms a later check rather than reading Mail");

    let service = f.make();
    assert_eq!(service.create(input).await.unwrap(), view);
    let list = service.list(BOT).await.unwrap();
    let text = serde_json::to_string(&list).unwrap();
    for private in ["private-account-id", "private-imcp-id", "private-fingerprint", "mail_messages_search", "V10:12"] {
        assert!(!text.contains(private), "{private}");
    }
    assert!(!list.templates.iter().find(|row| row.kind == "calendar").unwrap().available);
}

/// ts: semantic checks establish baseline, ignore disappearance, and atomically hand off one new message
#[tokio::test]
async fn semantic_checks_establish_baseline_ignore_disappearance_and_hand_off_one_new_message() {
    let f = Fixture::new(false);
    let service = f.make();
    let (_, view) = f.create(&service).await;
    let watches = f.watches(&service);
    let check = || async { watches.check_now(BOT, &view.id).await.unwrap() };
    assert_eq!(check().await, BotWatchOutcome::Baseline);
    assert_eq!(f.pending_event_ids().len(), 0);
    assert_eq!(check().await, BotWatchOutcome::NoChange);
    assert_eq!(f.pending_event_ids().len(), 0);
    f.messages.lock().unwrap().clear();
    assert_eq!(check().await, BotWatchOutcome::NoChange);
    assert_eq!(f.pending_event_ids().len(), 0);
    *f.messages.lock().unwrap() = vec![mail_message("second")];
    f.now.fetch_add(15 * 60_000, Ordering::SeqCst);
    assert_eq!(check().await, BotWatchOutcome::Changed);
    assert_eq!(f.pending_event_ids().len(), 1);
    let watch = f.routine().await.watch.unwrap();
    assert_eq!(watch.connector_baseline.unwrap().items()[0].id, "second");
    assert!(watch.pending.is_none(), "durable dispatcher ownership acknowledges only the matching pending transition");
    watches.dispose();
}

/// ts: test check previews without advancing baseline or dispatching and stale edits return current revision
#[tokio::test]
async fn test_check_previews_without_advancing_baseline_and_stale_edits_return_current_revision() {
    let f = Fixture::new(false);
    let service = f.make();
    let (_, view) = f.create(&service).await;
    let preview = json!({ "botId": BOT, "id": view.id.clone(), "expectedRevision": view.revision.clone() });
    let result = service.test_check(preview.clone()).await.unwrap();
    assert_eq!(result.result, "baseline");
    assert_eq!(result.item_count, 1);
    assert_eq!(result.preview, ["Project first"]);
    assert!(f.routine().await.watch.unwrap().connector_baseline.is_none());
    assert!(f.pending_event_ids().is_empty());
    let off = with(&preview, json!({ "mutationId": nonce(), "enabled": false }));
    let changed = service.set_enabled(off).await.unwrap();
    let error = service.test_check(preview).await.unwrap_err();
    assert_eq!(error.code, BotConnectorWatchErrorCode::RevisionConflict);
    let details = error.details.unwrap();
    assert_eq!(details.get("currentRevision").and_then(Value::as_str), Some(changed.revision.as_str()));
}

/// ts: Run now reserves a durable stable event and revision before dispatch; retry and expired receipt cannot repeat
#[tokio::test]
async fn run_now_reserves_a_durable_event_before_dispatch_and_cannot_repeat() {
    let f = Fixture::new(false);
    *f.emit_failure.lock().unwrap() = Some("process died after pending reservation");
    let (_, view) = f.create(&f.make()).await;
    let input = json!({
        "botId": BOT,
        "id": view.id.clone(),
        "expectedRevision": view.revision.clone(),
        "mutationId": nonce()
    });
    let died = f.make().run_now(input.clone()).await.unwrap_err();
    assert!(died.message.contains("process died"), "{died}");
    let reserved = f.routine().await;
    assert_ne!(reserved.updated_at.to_string(), view.revision);
    assert!(reserved.watch.unwrap().pending.is_some());
    assert_eq!(reserved.connector.unwrap().mutations.len(), 1);

    *f.emit_failure.lock().unwrap() = None;
    let replay = f.make().run_now(input.clone()).await.unwrap();
    assert!(replay.admitted);
    assert_eq!(replay.revision, reserved.updated_at.to_string());
    f.now.fetch_add(2 * 86_400_000, Ordering::SeqCst);
    edit(&f.store, &view.id, |row| row.connector.as_mut().unwrap().mutations.clear()).await;
    let expired = f.make().run_now(input).await.unwrap_err();
    assert_eq!(expired.code, BotConnectorWatchErrorCode::RevisionConflict);
}

/// ts: full edits, pause/resume and deletion are revisioned, replayable and never resurrect a deleted watch
#[tokio::test]
async fn full_edits_pause_resume_and_deletion_are_revisioned_and_replayable() {
    let f = Fixture::new(false);
    let service = f.make();
    let (input, view) = f.create(&service).await;
    let identity = |revision: &str| json!({ "botId": BOT, "id": view.id.clone(), "expectedRevision": revision, "mutationId": nonce() });
    let renamed = with(&with(&input, identity(&view.revision)), json!({ "name": "Renamed" }));
    let updated = service.update(renamed.clone()).await.unwrap();
    assert_eq!(updated.name, "Renamed");
    assert_ne!(updated.revision, view.revision);
    assert_eq!(f.make().update(renamed).await.unwrap(), updated);
    let off = with(&identity(&updated.revision), json!({ "enabled": false }));
    let paused = service.set_enabled(off).await.unwrap();
    assert_eq!(paused.state, "paused");
    let on = with(&identity(&paused.revision), json!({ "enabled": true }));
    let resumed = service.set_enabled(on).await.unwrap();
    assert!(resumed.enabled);
    let deletion = identity(&resumed.revision);
    assert!(service.remove(deletion.clone()).await.unwrap().removed);
    assert!(f.make().remove(deletion).await.unwrap().removed);
    assert!(service.list(BOT).await.unwrap().watches.is_empty());
    let resurrected = f.make().create(input).await.unwrap_err();
    assert_eq!(resurrected.code, BotConnectorWatchErrorCode::NotFound);
}

/// ts: revoked grants, missing Bots, unknown executable fields and expired source options refuse writes
#[tokio::test]
async fn revoked_grants_missing_bots_unknown_fields_and_expired_options_refuse_writes() {
    let f = Fixture::new(false);
    let service = f.make();
    let (input, view) = f.create(&service).await;
    let again = || with(&input, json!({ "mutationId": nonce() }));
    let executable = service.create(with(&again(), json!({ "tool": "shell" }))).await.unwrap_err();
    assert_eq!(executable.code, BotConnectorWatchErrorCode::InvalidRequest);
    f.now.fetch_add(16 * 60_000, Ordering::SeqCst);
    assert!(service.create(again()).await.unwrap_err().message.contains("expired"));
    f.allowed.store(false, Ordering::SeqCst);
    let resume = json!({
        "botId": BOT,
        "id": view.id.clone(),
        "expectedRevision": view.revision.clone(),
        "mutationId": nonce(),
        "enabled": true
    });
    assert!(service.set_enabled(resume).await.unwrap_err().message.contains("revoked"));
    f.exists.store(false, Ordering::SeqCst);
    assert!(service.create(again()).await.unwrap_err().message.contains("no longer exists"));
}

/// ts: UTF-16 prompt bounds admit CJK and fully escaped JSON at the contract boundary
#[tokio::test]
async fn utf16_prompt_bounds_admit_cjk_and_fully_escaped_json() {
    let f = Fixture::new(false);
    let service = f.make();
    let (input, _) = f.create(&service).await;
    let prompt =
        |text: &str, length: usize| with(&input, json!({ "mutationId": nonce(), "prompt": text.repeat(length) }));
    let cjk = service.create(prompt("界", 22_000)).await.unwrap();
    assert_eq!(cjk.prompt.encode_utf16().count(), 22_000);
    let escaped = service.create(prompt("\u{1}", 32_768)).await.unwrap();
    assert_eq!(escaped.prompt.encode_utf16().count(), 32_768);
    let long = service.create(prompt("界", 32_769)).await.unwrap_err();
    assert_eq!(long.code, BotConnectorWatchErrorCode::InvalidRequest);
}

/// ts: failure recovery and the actual routines tool can only pause a connector watch, preserving pending work and receipts
#[tokio::test]
async fn failure_recovery_and_the_routines_tool_can_only_pause_a_connector_watch() {
    let f = Fixture::new(false);
    *f.emit_failure.lock().unwrap() = Some("dispatch interrupted");
    let service = f.make();
    let (_, created) = f.create(&service).await;
    let run = json!({
        "botId": BOT,
        "id": created.id.clone(),
        "expectedRevision": created.revision.clone(),
        "mutationId": nonce()
    });
    assert!(service.run_now(run.clone()).await.unwrap_err().message.contains("dispatch interrupted"));
    let before = f.routine().await;
    let runs: Vec<ScheduledRun> = [3, 2, 1]
        .into_iter()
        .map(|index| ScheduledRun {
            finished_at: index + 1,
            result: "error".to_owned(),
            output: String::new(),
            failure: Some(BotRoutineFailure {
                kind: BotRoutineFailureKind::Temporary,
                code: "offline".to_owned(),
                detail: None,
                tool_name: None,
            }),
            ..finished(format!("run-{index}"), before.id.clone(), index)
        })
        .collect();
    let (raised, changed) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let (saved_runs, raising, changing) = (runs.clone(), raised.clone(), changed.clone());
    let ports = EventRoutineAfterRunPorts {
        store: f.store.clone(),
        runs: Arc::new(move |_| {
            let runs = saved_runs.clone();
            Box::pin(async move { Ok(runs) })
        }),
        raise_issue: Arc::new(move |issue| {
            raising.lock().unwrap().push(to_value(&issue.kind).unwrap());
            Box::pin(async { Ok(()) })
        }),
        resolve_issue: Arc::new(|_, _, _| Box::pin(async { Ok(()) })),
        changed: Arc::new(move |id| changing.lock().unwrap().push(id)),
    };
    event_routine_after_run(&event_routine_task(&before), &runs[0], &ports).await.unwrap();

    let paused = f.routine().await;
    assert!(!paused.enabled);
    assert!(paused.updated_at > before.updated_at);
    assert_eq!(*raised.lock().unwrap(), [Value::from("routine_paused")]);
    assert_eq!(*changed.lock().unwrap(), [BOT]);
    assert_eq!(paused.connector, before.connector, "internal pauses preserve mutation results and the source binding");
    let pending = |routine: &BotEventRoutine| routine.watch.clone().unwrap().pending.unwrap();
    assert_eq!(pending(&paused).event_id, pending(&before).event_id);
    assert_eq!(pending(&paused).revision, paused.updated_at, "the durable event follows the new revision");
    let resumed = service
        .set_enabled(json!({
            "botId": BOT,
            "id": created.id.clone(),
            "expectedRevision": paused.updated_at.to_string(),
            "mutationId": nonce(),
            "enabled": true
        }))
        .await
        .unwrap();
    // The Bot's `routines` tool reaches this store only through its `list` and `pause`.
    let tool_pause = f.store.pause(BOT, &created.id).await.unwrap();
    assert!(!tool_pause.enabled);
    let tool_paused = f.routine().await;
    assert!(!tool_paused.enabled);
    assert!(tool_paused.updated_at > resumed.revision.parse::<i64>().unwrap());
    assert_eq!(pending(&tool_paused).revision, tool_paused.updated_at);
    let replayed = service.run_now(run).await.unwrap();
    assert_eq!(
        to_value(&replayed).unwrap(),
        before.connector.unwrap().mutations[0].result,
        "the old run identity only replays its original receipt"
    );
    let on = BotEventRoutineUpdateInput { enabled: Some(true), ..Default::default() };
    let update = f.store.update(BOT, &created.id, on).await.unwrap_err();
    assert!(update.contains("connector watch controls"), "{update}");
    let remove = f.store.remove(BOT, &created.id).await.unwrap_err();
    assert!(remove.contains("connector watch controls"), "{remove}");
}

/// ts: Bot pause during Mail page one forbids page two and discards foreground previews and background baselines
#[tokio::test]
async fn bot_pause_during_mail_page_one_forbids_page_two() {
    for foreground in [true, false] {
        let f = Fixture::new(false);
        let (started, finish) = (Gate::new(), Gate::new());
        let searches = Arc::new(AtomicUsize::new(0));
        let mut ports = f.ports();
        let (starting, finishing, searching) = (started.clone(), finish.clone(), searches.clone());
        ports.with_port = f.mail_port(Arc::new(move |tool| {
            let (starting, finishing, searching) = (starting.clone(), finishing.clone(), searching.clone());
            Box::pin(async move {
                if tool == ImcpWatchTool::MailMailboxesList {
                    return Ok(mailbox_list());
                }
                searching.fetch_add(1, Ordering::SeqCst);
                starting.open();
                finishing.wait().await;
                Ok(message_page(vec![mail_message("one")], 2, Value::from("opaque-page-two")))
            })
        }));
        let service = create_bot_connector_watch_service(ports);
        let (_, view) = f.create(&service).await;
        let routine = f.routine().await;
        let reading = tokio::spawn(async move {
            if foreground {
                let preview = json!({ "botId": BOT, "id": view.id, "expectedRevision": view.revision });
                service.test_check(preview).await.is_ok()
            } else {
                service.check(routine, AbortSignal::new()).await.is_ok()
            }
        });
        started.wait().await;
        f.paused.store(true, Ordering::SeqCst);
        finish.open();
        assert!(!reading.await.unwrap(), "a paused read returns neither previews nor a baseline");
        assert_eq!(searches.load(Ordering::SeqCst), 1, "no second page may be read after the Bot pauses");
        assert!(f.routine().await.watch.unwrap().connector_baseline.is_none());
        assert!(f.pending_event_ids().is_empty());
    }
}

/// ts: source discovery checks pause between metadata operations and explicit pause aborts the active transport signal
#[tokio::test]
async fn source_discovery_checks_pause_and_explicit_pause_aborts_the_active_signal() {
    let f = Fixture::new(false);
    let (started, finish) = (Gate::new(), Gate::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let active: Arc<Mutex<Option<AbortSignal>>> = Arc::default();
    let mut ports = f.ports();
    let (starting, finishing, calling, seen) = (started.clone(), finish.clone(), calls.clone(), active.clone());
    ports.discover = Arc::new(move |_, signal, assert_active| {
        let (starting, finishing, calling) = (starting.clone(), finishing.clone(), calling.clone());
        *seen.lock().unwrap() = Some(signal);
        Box::pin(async move {
            assert_active().await?;
            calling.fetch_add(1, Ordering::SeqCst);
            starting.open();
            finishing.wait().await;
            assert_active().await?;
            calling.fetch_add(1, Ordering::SeqCst);
            Ok(ConnectorDiscoveryOutput { bindings: vec![mail_binding()], unavailable_reasons: vec![] })
        })
    });
    let service = create_bot_connector_watch_service(ports);
    let discovering = service.clone();
    let pending = tokio::spawn(async move { discovering.discover_sources(BOT, None).await });
    started.wait().await;
    f.paused.store(true, Ordering::SeqCst);
    service.pause_bot(BOT);
    assert!(active.lock().unwrap().as_ref().unwrap().is_aborted());
    finish.open();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// ts: pause followed by resume before an old read finishes does not record a source failure or disable the watch
#[tokio::test]
async fn pause_then_resume_before_an_old_read_finishes_records_no_source_failure() {
    let f = Fixture::new(false);
    let (started, finish) = (Gate::new(), Gate::new());
    let mut ports = f.ports();
    let (starting, finishing) = (started.clone(), finish.clone());
    ports.with_port = f.mail_port(Arc::new(move |tool| {
        let (starting, finishing) = (starting.clone(), finishing.clone());
        Box::pin(async move {
            if tool == ImcpWatchTool::MailMailboxesList {
                return Ok(mailbox_list());
            }
            starting.open();
            finishing.wait().await;
            Ok(message_page(vec![mail_message("late")], 1, Value::Null))
        })
    }));
    let service = create_bot_connector_watch_service(ports);
    let (_, view) = f.create(&service).await;
    let watches = create_bot_watches(BotWatchDependencies {
        paused: Arc::new(|_, _| Box::pin(async { panic!("an interruption is not a source failure") })),
        ..f.watch_deps(&service)
    });
    let (checking, id) = (watches.clone(), view.id.clone());
    let checking = tokio::spawn(async move { checking.check_now(BOT, &id).await.unwrap() });
    started.wait().await;
    f.paused.store(true, Ordering::SeqCst);
    service.pause_bot(BOT);
    f.paused.store(false, Ordering::SeqCst);
    finish.open();
    assert_eq!(checking.await.unwrap(), BotWatchOutcome::Skipped);
    let row = f.routine().await;
    assert!(row.enabled);
    let watch = row.watch.unwrap();
    assert_eq!(watch.failures, 0);
    assert!(watch.last_error.is_none());
    assert!(watch.connector_baseline.is_none());
    watches.dispose();
}

/// ts: aggregate prompt capacity is atomic across service instances and refused edits leave the accepted list intact
#[tokio::test]
async fn aggregate_prompt_capacity_is_atomic_across_service_instances() {
    const BUDGET: usize = 900 * 1024;
    let f = Fixture::new(false);
    let services = [f.make(), f.make()];
    let mut choices = Vec::new();
    for service in &services {
        choices.push(service.discover_sources(BOT, None).await.unwrap().choices[0].id.clone());
    }
    let creating = (0..16).map(|index: usize| {
        let cjk = index % 2 == 1;
        let chosen = usize::from(!cjk);
        services[chosen].create(json!({
            "botId": BOT,
            "sourceChoiceId": choices[chosen].clone(),
            "mutationId": nonce(),
            "name": format!("Mail {index}"),
            "prompt": if cjk { "界" } else { "\u{1}" }.repeat(32_768),
            "condition": { "kind": "email", "unreadOnly": false },
            "everyMinutes": 15
        }))
    });
    let results = futures_util::future::join_all(creating).await;
    let accepted = results.iter().filter(|result| result.is_ok()).count();
    assert!(accepted > 0 && accepted < 16, "{accepted}");
    for error in results.iter().filter_map(|result| result.as_ref().err()) {
        assert_eq!(error.code, BotConnectorWatchErrorCode::InvalidRequest);
    }
    let list = services[0].list(BOT).await.unwrap();
    assert_eq!(list.watches.len(), accepted);
    assert!(size(&list) <= BUDGET);
    let target = list.watches.iter().find(|row| row.prompt.starts_with('界')).unwrap().clone();
    let escaped = "\u{1}".repeat(32_768);
    let mut candidate = list.clone();
    candidate.watches.iter_mut().find(|row| row.id == target.id).unwrap().prompt = escaped.clone();
    assert!(size(&candidate) > BUDGET, "the attempted edit independently crosses the aggregate budget");
    let refused = services[0].update(json!({
        "botId": BOT,
        "id": target.id.clone(),
        "expectedRevision": target.revision.clone(),
        "mutationId": nonce(),
        "name": target.name.clone(),
        "prompt": escaped,
        "condition": to_value(&target.condition).unwrap(),
        "everyMinutes": i64::from(target.every_minutes)
    }));
    let refused = refused.await.unwrap_err();
    assert!(refused.message.contains("Shorten"), "{refused}");
    assert_eq!(services[0].list(BOT).await.unwrap(), list);
}

/// ts: bounded watch metadata stays valid UTF-16 and saved config rejects unpaired surrogates
#[tokio::test]
async fn bounded_watch_metadata_stays_valid_utf16_and_saved_config_rejects_unpaired_surrogates() {
    let bounded = |pairs: usize| format!("X{}", "😀".repeat(pairs));
    let invalid = |unit: u16| {
        let mut units: Vec<u16> = "invalid".encode_utf16().collect();
        units.push(unit);
        Value::String(JsString::from_utf16(&units))
    };
    let f = Fixture::new(false);
    let mut long = mail_binding();
    long.labels.account_label = bounded(250);
    long.labels.resource_label = bounded(250);
    *f.found.lock().unwrap() = (vec![long], vec![bounded(100)]);
    let service = f.make();
    let sources = service.discover_sources(BOT, None).await.unwrap();
    assert_eq!(sources.choices[0].resource_label, bounded(249));
    assert_eq!(sources.choices[0].account_label, bounded(249));
    assert_eq!(sources.unavailable_reasons[0], bounded(99));
    let input = json!({
        "botId": BOT,
        "mutationId": nonce(),
        "sourceChoiceId": sources.choices[0].id.clone(),
        "name": "Mail 😀",
        "prompt": "Summarize 😀",
        "condition": { "kind": "email", "unreadOnly": false },
        "everyMinutes": 15
    });
    let created = service.create(input.clone()).await.unwrap();
    assert_eq!(
        created.source,
        ScheduledTaskConnectorSourceLabels {
            provider_label: "iMCP Mail".to_owned(),
            account_label: bounded(249),
            resource_label: bounded(249),
        }
    );
    for field in ["name", "prompt"] {
        let replace = |unit: u16| {
            let mut fields = with(&input, json!({ "mutationId": nonce() })).as_object().unwrap().clone();
            fields.insert(field, invalid(unit));
            Value::Object(fields)
        };
        let error = service.create(replace(0xD83D)).await.unwrap_err();
        assert_eq!(error.code, BotConnectorWatchErrorCode::InvalidRequest, "{field}");
        let identity = json!({ "id": created.id.clone(), "expectedRevision": created.revision.clone() });
        let error = service.update(with(&replace(0xDE00), identity)).await.unwrap_err();
        assert_eq!(error.code, BotConnectorWatchErrorCode::InvalidRequest, "{field}");
    }
    // Inserted, as `json!` would already repair the text.
    let mut email = json!({ "kind": "email", "unreadOnly": false }).as_object().unwrap().clone();
    email.insert("subject", invalid(0xD83D));
    let mut fields = with(&input, json!({ "mutationId": nonce() })).as_object().unwrap().clone();
    fields.insert("condition", Value::Object(email));
    let error = service.create(Value::Object(fields)).await.unwrap_err();
    assert!(error.message.contains("invalid text"), "{error}");

    // An error cut by an earlier build ends in half of a pair.
    let file = bot_session_directory(&f.root, BOT).unwrap().join("event-routines.json");
    let half = format!("\"lastError\":\"{}\\ud83d\",\"failures\"", bounded(99));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"failures\""));
    std::fs::write(&file, text.replacen("\"failures\"", &half, 1)).unwrap();
    let list = service.list(BOT).await.unwrap();
    assert_eq!(
        list.watches[0].last_error.as_deref(),
        Some(format!("{}\u{fffd}", bounded(99)).as_str()),
        "an already truncated stored error is repaired before native projection"
    );
    let shown = aiden_json::to_string(&json!({
        "sources": to_value(&sources).unwrap(),
        "list": to_value(&list).unwrap()
    }));
    assert!(!shown.to_ascii_lowercase().contains("\\ud"), "no orphan surrogate reaches native JSON decoders");

    let mut unnamed = mail_binding();
    unnamed.labels.account_label = String::new();
    unnamed.labels.resource_label = "   ".to_owned();
    *f.found.lock().unwrap() = (vec![unnamed], vec![]);
    let unnamed = service.discover_sources(BOT, None).await.unwrap();
    assert_eq!(unnamed.choices[0].account_label, "Selected Mail account");
    assert_eq!(unnamed.choices[0].resource_label, "Mail mailbox");
}

/// ts: multi-connector metadata overflow refuses discovery atomically without replacing or publishing source choices
#[tokio::test]
async fn multi_connector_metadata_overflow_refuses_discovery_atomically() {
    let f = Fixture::new(false);
    let service = f.make();
    let original = service.discover_sources(BOT, None).await.unwrap();
    let create = |name: &str| {
        service.create(json!({
            "botId": BOT,
            "sourceChoiceId": original.choices[0].id.clone(),
            "mutationId": nonce(),
            "name": name,
            "prompt": "Summarize.",
            "condition": { "kind": "email", "unreadOnly": false },
            "everyMinutes": 15
        }))
    };
    let established = create("Saved source").await.unwrap();
    let long: Vec<BotConnectorWatchBinding> = (0..500)
        .map(|index| {
            let mut binding = mail_binding();
            binding.server_id = format!("synthetic-connector-{}", index / 50);
            binding.connection.source_id = binding.server_id.clone();
            binding.mailbox = Some(format!("synthetic-box-{index}"));
            binding.labels = ScheduledTaskConnectorSourceLabels {
                provider_label: format!("Mail {}", index / 50),
                account_label: "界".repeat(500),
                resource_label: "界".repeat(500),
            };
            binding
        })
        .collect();
    for connector in long.chunks(50) {
        let mailboxes: Vec<Value> = connector
            .iter()
            .map(|source| {
                json!({
                    "@id": source.mailbox.clone().unwrap(),
                    "name": source.labels.resource_label.clone(),
                    "account": {
                        "@id": source.account.clone().unwrap(),
                        "email": source.labels.account_label.clone()
                    }
                })
            })
            .collect();
        let listed = json!({ "@type": "ItemList", "itemListElement": mailboxes });
        assert!(size(&listed) < 256 * 1024, "each connector's metadata independently fits the source-read bound");
    }
    *f.found.lock().unwrap() = (long, vec![]);
    for bot_id in [BOT, "bot_large_one", "bot_large_two", "bot_large_three", "bot_large_four", "bot_large_five"] {
        let error = service.discover_sources(bot_id, None).await.unwrap_err();
        assert_eq!(error.code, BotConnectorWatchErrorCode::Unavailable);
        assert!(error.message.contains("Source labels") && error.message.contains("Narrow"), "{error}");
    }
    let saved = create("Original source").await.unwrap();
    assert_eq!(saved.source.resource_label, "Inbox", "a refused refresh keeps the earlier source option");
    *f.found.lock().unwrap() = (vec![mail_binding()], vec![]);
    let later = service.discover_sources("bot_after_refusals", None).await.unwrap();
    assert_eq!(later.choices.len(), 1, "refused results publish no options into the bounded global cache");
    let ids: Vec<String> = service.list(BOT).await.unwrap().watches.into_iter().map(|row| row.id).collect();
    assert_eq!(ids, [established.id, saved.id]);
}

/// The connectors a Bot's model admission opens while its event runs.
fn admission_inventory(inspected: Arc<Mutex<Vec<String>>>) -> BotMcpInventoryDeps {
    let server = |id: &str| McpServer {
        id: id.to_owned(),
        name: id.to_owned(),
        command: Some("synthetic-only".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(vec![server("private-imcp-id"), server("unrelated-connector")])),
        credential_signature: Arc::new(|_, _| Ok("c".repeat(64))),
        inspect_tools: Arc::new(move |server, _| {
            inspected.lock().unwrap().push(server.id.clone());
            let tool = json!({
                "name": "read",
                "inputSchema": { "type": "object", "properties": {} },
                "annotations": { "readOnlyHint": true }
            });
            Ok(vec![aiden_json::from_value::<BotMcpRemoteTool>(tool).unwrap()])
        }),
        reconcile_incarnations: Arc::new(|resources| {
            let row = |(source_id, _): &(String, String)| BotMcpIncarnationRow {
                source_id: source_id.clone(),
                resource_incarnation: "a".repeat(43),
                credential_incarnation: "b".repeat(43),
            };
            Ok(resources.iter().map(row).collect())
        }),
        deadline_ms: None,
        scope_cache: Some(BotMcpScopeCache::new(Default::default())),
        report_failure: None,
    }
}

/// ts: connector event model execution inherits the selected scope across awaits and real inventory cache misses
#[tokio::test]
async fn connector_event_model_execution_inherits_the_selected_scope() {
    let f = Fixture::new(false);
    let (_, view) = f.create(&f.make()).await;
    let routine = f.routine().await;
    let inspected: Arc<Mutex<Vec<String>>> = Arc::default();
    let (accepted, inspecting, at) = (routine.clone(), inspected.clone(), f.now.load(Ordering::SeqCst));
    let runner = create_bot_event_runner(BotEventRunnerDependencies {
        execute: Arc::new(move |task, options| {
            let (accepted, inspecting) = (accepted.clone(), inspecting.clone());
            Box::pin(async move {
                tokio::task::yield_now().await;
                assert_eq!(bot_connector_inventory_server().as_deref(), Some("private-imcp-id"));
                let mut restriction = bot_connector_execution_restriction().unwrap();
                assert_eq!(restriction.routine_id, accepted.id);
                assert_eq!(restriction.revision, accepted.updated_at);
                assert_eq!(restriction.binding.adapter, "imcp-mail-v1");
                assert_eq!(restriction.binding.account.as_deref(), Some("private-account-id"));
                restriction.binding.mailbox = Some("forged-other-mailbox".to_owned());
                let kept = bot_connector_execution_restriction().unwrap();
                assert_eq!(
                    kept.binding.mailbox.as_deref(),
                    Some("V10:12"),
                    "callers cannot change the captured source"
                );
                restriction.binding.account = Some("other-account".to_owned());
                let switched: Result<(), String> = run_restricted_scope(restriction, async { Ok(()) }).await;
                assert!(switched.unwrap_err().contains("cannot switch its accepted account"));
                let inventory = admission_inventory(inspecting);
                let scopes =
                    run_blocking_scoped(move |_| resolve_bot_mcp_inventory(&BotAbortSignal::new(), &inventory))
                        .await
                        .unwrap()
                        .unwrap();
                let servers: Vec<_> = scopes.iter().map(|scope| scope.server_id.as_str()).collect();
                assert_eq!(servers, ["private-imcp-id"]);
                Ok(finished(options.run_id, task.id, at))
            })
        }),
        undelivered: Arc::new(|_| false),
        run_started: None,
        run_ended: None,
    });
    assert!(runner.run(&routine, &watch_event("synthetic-change", "New mail"), None).await.unwrap());
    assert_eq!(*inspected.lock().unwrap(), ["private-imcp-id"], "model admission cannot connect the unrelated server");
    assert!(bot_connector_inventory_server().is_none());
    assert!(bot_connector_execution_restriction().is_none());
    assert_eq!(view.id, routine.id);
}

fn calendar_window(minutes: u32) -> ConnectorWatchCondition {
    ConnectorWatchCondition::Calendar { look_ahead_minutes: minutes, timezone: "America/New_York".to_owned() }
}

/// ts: production event ownership ports retain the accepted Mail or Calendar boundary in preparation and claim
#[tokio::test]
async fn production_event_ownership_ports_retain_the_accepted_boundary() {
    for calendar in [false, true] {
        let f = Fixture::new(calendar);
        let service = f.make();
        let (input, view) = f.create(&service).await;
        let routine = f.routine().await;
        let seen: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let inspect = {
            let (seen, routine) = (seen.clone(), routine.clone());
            move |stage: &'static str| {
                let (seen, routine) = (seen.clone(), routine.clone());
                async move {
                    tokio::task::yield_now().await;
                    let mut scope = bot_connector_execution_restriction().unwrap();
                    assert_eq!(scope.routine_id, routine.id);
                    assert_eq!(scope.revision, routine.updated_at);
                    assert_eq!(scope.binding.adapter, if calendar { "composio-calendar-v1" } else { "imcp-mail-v1" });
                    if calendar {
                        assert_eq!(scope.condition, Some(calendar_window(60)));
                        scope.condition = Some(calendar_window(1440));
                        let retained = bot_connector_execution_restriction().unwrap().condition;
                        assert_eq!(retained, Some(calendar_window(60)), "returned facts cannot widen the window");
                    }
                    seen.lock().unwrap().push(stage);
                }
            }
        };
        let (preparing, claiming, running) = (inspect.clone(), inspect.clone(), inspect);
        let (prepare, claim) = create_event_model_ownership_ports(
            Arc::new(move |_| {
                let inspected = preparing("prepare");
                Box::pin(async move {
                    inspected.await;
                    Ok("a".repeat(64))
                })
            }),
            Arc::new(move |_, _, _| {
                let inspected = claiming("claim");
                Box::pin(async move {
                    inspected.await;
                    Ok(())
                })
            }),
        );
        let event = watch_event("bounded-transition", "Synthetic change");
        prepare(routine.clone()).await.unwrap();
        claim(routine.clone(), event.clone(), Some("a".repeat(64))).await.unwrap();
        let at = f.now.load(Ordering::SeqCst);
        let runner = create_bot_event_runner(BotEventRunnerDependencies {
            execute: Arc::new(move |task, options| {
                let inspected = running("run");
                Box::pin(async move {
                    inspected.await;
                    Ok(finished(options.run_id, task.id, at))
                })
            }),
            undelivered: Arc::new(|_| false),
            run_started: None,
            run_ended: None,
        });
        assert!(runner.run(&routine, &event, None).await.unwrap());
        assert_eq!(*seen.lock().unwrap(), ["prepare", "claim", "run"]);
        assert!(bot_connector_execution_restriction().is_none());
        if !calendar {
            continue;
        }

        let mut invalid = routine.clone();
        invalid.connector.as_mut().unwrap().condition = calendar_window(14);
        let refused = prepare(invalid.clone()).await.unwrap_err();
        assert!(refused.contains("accepted window condition"), "{refused}");
        let refused = claim(invalid, watch_event("refused", "data"), None).await.unwrap_err();
        assert!(refused.contains("accepted window condition"), "{refused}");
        assert_eq!(seen.lock().unwrap().len(), 3, "invalid windows never reach either model phase");

        let attempts: Arc<Mutex<Vec<(i64, Option<ConnectorWatchCondition>)>>> = Arc::default();
        let attempting = attempts.clone();
        let (prepare, claim) = create_event_model_ownership_ports(
            Arc::new(|_| Box::pin(async { Ok("a".repeat(64)) })),
            Arc::new(move |_, _, _| {
                let scope = bot_connector_execution_restriction().unwrap();
                attempting.lock().unwrap().push((scope.revision, scope.condition));
                Box::pin(async { Err("Unknown model ownership response".to_owned()) })
            }),
        );
        let event_id = format!("{}-transition", "c".repeat(24));
        let pending = BotWatchPending {
            event_id: event_id.clone(),
            payload: "Original window output".to_owned(),
            revision: routine.updated_at,
            next_attempt_at: at,
        };
        edit(&f.store, &routine.id, |row| row.watch.as_mut().unwrap().pending = Some(pending)).await;
        let dispatcher = create_bot_routine_event_dispatcher(BotRoutineEventDispatcherDependencies {
            store: Arc::new(f.store.clone()),
            run: Arc::new(|_, _, _| Box::pin(async { panic!("A failed claim cannot run.") })),
            prepare_routine_execution: Some(prepare),
            claim_routine_execution: Some(claim),
            claim_failed: None,
            claim_recovered: None,
            authorize_run: None,
            is_paused: Arc::new(|_| Box::pin(async { false })),
            limits: None,
            payload_chars: None,
            merge_held: None,
            held_dropped: None,
            now: Arc::new(move || at),
            time_zone: Arc::new(|| "UTC".to_owned()),
            set_timer: Arc::new(|_, _| TimerHandle::new(|| {})),
            on_error: None,
        });
        let transition = BotRoutineEvent {
            watch_revision: Some(routine.updated_at),
            ..BotRoutineEvent::simple(event_id, "Original window output")
        };
        let unknown = dispatcher.emit(BOT, &routine.id, transition).await.unwrap_err();
        assert!(unknown.contains("Unknown model ownership response"), "{unknown}");
        let running = f.routine().await.running.unwrap();
        assert_eq!(running[0].execution.as_ref().unwrap().condition, Some(calendar_window(60)));
        dispatcher.rearm(f.store.list(BOT).await.unwrap()).await.unwrap();
        dispatcher.idle().await;
        let original = (routine.updated_at, Some(calendar_window(60)));
        assert_eq!(
            *attempts.lock().unwrap(),
            [original.clone(), original],
            "recovery never substitutes a later window or source revision into the original claim"
        );
        let widened = json!({
            "id": routine.id.clone(),
            "expectedRevision": view.revision.clone(),
            "mutationId": nonce(),
            "condition": to_value(&calendar_window(120)).unwrap()
        });
        service.update(with(&input, widened)).await.unwrap();
        dispatcher.rearm(f.store.list(BOT).await.unwrap()).await.unwrap();
        dispatcher.idle().await;
        assert_eq!(attempts.lock().unwrap().len(), 2, "a changed condition cancels the original event");
        let latest = f.routine().await;
        assert!(latest.running.is_none());
        assert_eq!(latest.connector.unwrap().condition, calendar_window(120));
        dispatcher.dispose();
    }
}

/// ts: Calendar initial upcoming events durably hand off once while Mail keeps its quiet first baseline
#[tokio::test]
async fn calendar_initial_upcoming_events_durably_hand_off_once() {
    let f = Fixture::new(true);
    let service = f.make();
    let (_, view) = f.create(&service).await;
    let preview = json!({ "botId": BOT, "id": view.id.clone(), "expectedRevision": view.revision.clone() });
    assert_eq!(service.test_check(preview).await.unwrap().change_count, 1);
    let templates = service.list(BOT).await.unwrap().templates;
    assert!(templates.iter().find(|row| row.kind == "calendar").unwrap().available);
    assert!(!templates.iter().find(|row| row.kind == "email").unwrap().available);

    *f.emit_failure.lock().unwrap() = Some("dispatcher lost before ownership");
    let watches = f.watches(&service);
    assert_eq!(watches.check_now(BOT, &view.id).await.unwrap(), BotWatchOutcome::Changed);
    watches.dispose();
    let reopened = store_at(f.root.clone(), f.now.clone());
    let saved = reopened.list(BOT).await.unwrap().remove(0).watch.unwrap();
    let Some(BotConnectorWatchBaseline::Calendar(baseline)) = &saved.connector_baseline else {
        panic!("a Calendar baseline")
    };
    assert_eq!(baseline.version, 1);
    let pending = saved.pending.unwrap();
    assert_eq!(f.calendar_reads.load(Ordering::SeqCst), 2);

    *f.emit_failure.lock().unwrap() = None;
    let watches = f.watches(&service);
    watches.check_now(BOT, &view.id).await.unwrap();
    assert_eq!(f.pending_event_ids(), [pending.event_id]);
    assert_eq!(f.calendar_reads.load(Ordering::SeqCst), 2, "recovery delivers the saved transition before a read");
    assert_eq!(watches.check_now(BOT, &view.id).await.unwrap(), BotWatchOutcome::NoChange);
    assert_eq!(f.pending_event_ids().len(), 1);
    watches.dispose();
    let sources = service.discover_sources(BOT, None).await.unwrap();
    let wrong = service.create(json!({
        "botId": BOT,
        "mutationId": nonce(),
        "sourceChoiceId": sources.choices[0].id.clone(),
        "name": view.name,
        "prompt": view.prompt,
        "condition": { "kind": "email", "unreadOnly": false },
        "everyMinutes": 15
    }));
    assert!(wrong.await.unwrap_err().message.contains("matching"));
}

async fn calendar_baseline(service: &BotConnectorWatchService, routine: BotEventRoutine) -> BotConnectorWatchBaseline {
    match service.check(routine, AbortSignal::new()).await {
        BotWatchCheck::Ok { connector: Some(connector), .. } => connector.baseline,
        BotWatchCheck::Ok { .. } => panic!("a connector result"),
        BotWatchCheck::Err { error, .. } => panic!("{error}"),
    }
}

/// ts: malformed or cross-account saved Calendar history refuses reads and edits without resetting or overwriting it
#[tokio::test]
async fn malformed_or_cross_account_saved_calendar_history_refuses_reads_and_edits() {
    for corruption in ["account", "identity", "undefined-kind"] {
        let f = Fixture::new(true);
        let service = f.make();
        let (_, view) = f.create(&service).await;
        let baseline = calendar_baseline(&service, f.routine().await).await;
        edit(&f.store, &view.id, |row| {
            row.watch = Some(BotWatchState { connector_baseline: Some(baseline), ..Default::default() });
        })
        .await;
        let file = bot_session_directory(&f.root, BOT).unwrap().join("event-routines.json");
        let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let saved = &mut raw[0]["watch"]["connectorBaseline"];
        match corruption {
            "account" => saved["accountId"] = "different-account".into(),
            "identity" => saved["items"][0]["id"] = "forged-occurrence".into(),
            _ => *saved = serde_json::json!({ "items": [] }),
        }
        std::fs::write(&file, raw.to_string()).unwrap();
        let (before, reads) = (std::fs::read(&file).unwrap(), f.calendar_reads.load(Ordering::SeqCst));
        let reopened = store_at(f.root.clone(), f.now.clone());
        let listed = reopened.list(BOT).await.unwrap_err();
        assert!(listed.contains("history is invalid"), "{corruption}: {listed}");
        let disabled = reopened.mutate(
            BOT,
            &view.id,
            |mut row, _| {
                row.enabled = false;
                Box::pin(async move { Ok((Some(row), ())) })
            },
            None,
        );
        assert!(disabled.await.unwrap_err().contains("history is invalid"), "{corruption}");
        assert_eq!(std::fs::read(&file).unwrap(), before, "{corruption}");
        assert_eq!(f.calendar_reads.load(Ordering::SeqCst), reads, "{corruption}");
    }
}

/// The dispatcher of the process about to be killed: it reports the saved event and never takes it.
struct Dying;

#[async_trait]
impl EventEmitPort for Dying {
    async fn emit(&self, _: &str, _: &str, event: BotRoutineEvent) -> Result<BotRoutineEventOutcome, String> {
        saved_then_hang(&event.event_id).await
    }
}

/// ts: SIGKILL after Calendar's first baseline publication recovers the exact transition without reading or firing twice
#[tokio::test]
async fn sigkill_after_calendars_first_baseline_publication_recovers_the_exact_transition() {
    if let Some(root) = is_crash_child() {
        let f = Fixture::at(root, true);
        let service = f.make();
        let id = f.routine().await.id;
        let watches =
            create_bot_watches(BotWatchDependencies { dispatcher: Arc::new(Dying), ..f.watch_deps(&service) });
        watches.check_now(BOT, &id).await.unwrap();
        panic!("the process is killed while its dispatcher holds the event");
    }
    let f = Fixture::new(true);
    let (_, view) = f.create(&f.make()).await;
    let saved = crash_after_save(
        "connector_service::sigkill_after_calendars_first_baseline_publication_recovers_the_exact_transition",
        &f.root,
    )
    .await;
    let persisted = store_at(f.root.clone(), f.now.clone()).list(BOT).await.unwrap().remove(0).watch.unwrap();
    assert_eq!(persisted.pending.unwrap().event_id, saved);
    assert_eq!(persisted.connector_baseline.unwrap().items().len(), 1);

    let f = Fixture { _tmp: f._tmp, ..Fixture::at(f.root, true) };
    let service = f.make();
    let watches = f.watches(&service);
    assert_eq!(watches.check_now(BOT, &view.id).await.unwrap(), BotWatchOutcome::Changed);
    assert_eq!(f.pending_event_ids(), std::slice::from_ref(&saved));
    assert_eq!(f.calendar_reads.load(Ordering::SeqCst), 0);
    assert_eq!(watches.check_now(BOT, &view.id).await.unwrap(), BotWatchOutcome::NoChange);
    assert_eq!(f.pending_event_ids(), std::slice::from_ref(&saved));
    assert_eq!(f.calendar_reads.load(Ordering::SeqCst), 1);
    let changed = service.update(json!({
        "botId": BOT,
        "id": view.id.clone(),
        "expectedRevision": view.revision,
        "mutationId": nonce(),
        "name": view.name,
        "prompt": view.prompt,
        "condition": { "kind": "calendar", "lookAheadMinutes": 120, "timezone": "UTC" },
        "everyMinutes": 15
    }));
    let changed = changed.await.unwrap();
    assert_eq!(
        watches.check_now(BOT, &changed.id).await.unwrap(),
        BotWatchOutcome::NoChange,
        "window and timezone edits preserve the same source's occurrence ledger"
    );
    assert_eq!(f.pending_event_ids(), [saved]);
    watches.dispose();
}

/// A source authority that can be revoked at one exact point of a publication.
#[derive(Clone)]
struct Authority {
    signal: Arc<Mutex<AbortSignal>>,
    armed: Arc<AtomicBool>,
    admitted: Arc<AtomicBool>,
    released: Arc<AtomicUsize>,
    folder: PathBuf,
}

impl Authority {
    fn new(root: &std::path::Path) -> Self {
        Self {
            signal: Arc::new(Mutex::new(AbortSignal::new())),
            armed: Arc::default(),
            admitted: Arc::default(),
            released: Arc::default(),
            folder: bot_session_directory(root, BOT).unwrap(),
        }
    }

    fn revoke(&self, reason: &str) {
        self.signal.lock().unwrap().abort(reason);
    }

    fn restore(&self) {
        self.armed.store(false, Ordering::SeqCst);
        *self.signal.lock().unwrap() = AbortSignal::new();
    }

    fn is_armed(&self) -> bool {
        self.armed.load(Ordering::SeqCst)
    }

    /// The new file is written and synced beside the old one, and not yet in its place.
    fn staged(&self) -> bool {
        let files = std::fs::read_dir(&self.folder).into_iter().flatten();
        files.flatten().any(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
    }

    /// Admissions whose last check before publication runs `on_validate`.
    fn authorize(
        &self,
        on_validate: impl Fn(Authority) -> BoxFuture<'static, ()> + Send + Sync + 'static,
    ) -> AuthorizePort {
        let (authority, on_validate) = (self.clone(), Arc::new(on_validate));
        Arc::new(move |_, _, _| {
            authority.admitted.store(true, Ordering::SeqCst);
            let (validating, releasing) = (authority.clone(), authority.released.clone());
            let on_validate = on_validate.clone();
            let admission = BotConnectorSourceAdmission::new(authority.signal.lock().unwrap().clone())
                .with_revalidate(move || {
                    let validated = on_validate(validating.clone());
                    Box::pin(async move {
                        validated.await;
                        Ok(())
                    })
                })
                .with_release(move || {
                    releasing.fetch_add(1, Ordering::SeqCst);
                });
            Box::pin(async move { Ok(admission) })
        })
    }
}

type AuthorizePort = Arc<
    dyn Fn(
            String,
            BotConnectorWatchBinding,
            Option<AbortSignal>,
        ) -> BoxFuture<'static, Result<BotConnectorSourceAdmission, BotConnectorWatchError>>
        + Send
        + Sync,
>;

/// ts: source revocation at the real create/update durable publication boundary leaves no edit, receipt or history mutation
#[tokio::test]
async fn source_revocation_at_the_durable_publication_boundary_leaves_no_mutation() {
    for action in ["create", "update"] {
        for stage in ["before-store", "staged-fsync", "validation-await"] {
            let f = Fixture::new(true);
            let authority = Authority::new(&f.root);
            let (root, opening) = (f.root.clone(), authority.clone());
            // The store asks for its folder first thing, after the service's own last look at the grant.
            let open = move || {
                if stage == "before-store" && opening.is_armed() && opening.admitted.load(Ordering::SeqCst) {
                    opening.revoke("Source revoked before the store's own change");
                }
                root.clone()
            };
            let store = store_with(Arc::new(open), f.now.clone());
            let mut ports = f.ports();
            ports.store = store.clone();
            ports.authorize = authority.authorize(move |authority| {
                if stage == "staged-fsync" && authority.is_armed() {
                    assert!(authority.staged(), "the final fence runs once the new file is durable");
                    authority.revoke("Source revoked after staged fsync");
                }
                Box::pin(async move {
                    tokio::task::yield_now().await;
                    if stage == "validation-await" && authority.is_armed() {
                        authority.revoke("Source revoked during final validation");
                    }
                })
            });
            let service = create_bot_connector_watch_service(ports);
            let sources = service.discover_sources(BOT, None).await.unwrap();
            let input = json!({
                "botId": BOT,
                "mutationId": nonce(),
                "sourceChoiceId": sources.choices[0].id.clone(),
                "name": "Original",
                "prompt": "Prepare.",
                "condition": { "kind": "calendar", "lookAheadMinutes": 60, "timezone": "UTC" },
                "everyMinutes": 15
            });
            let mut update = None;
            if action == "update" {
                let view = service.create(input.clone()).await.unwrap();
                let baseline = calendar_baseline(&service, store.list(BOT).await.unwrap().remove(0)).await;
                let at = f.now.load(Ordering::SeqCst);
                edit(&store, &view.id, move |row| {
                    row.watch = Some(BotWatchState {
                        connector_baseline: Some(baseline),
                        pending: Some(BotWatchPending {
                            event_id: "aaaaaaaaaaaaaaaaaaaaaaaa-owed".to_owned(),
                            payload: "Prior obligation".to_owned(),
                            revision: row.updated_at,
                            next_attempt_at: at,
                        }),
                        ..Default::default()
                    });
                })
                .await;
                update = Some(json!({
                    "botId": BOT,
                    "id": view.id,
                    "expectedRevision": view.revision,
                    "mutationId": nonce(),
                    "name": "Revoked edit",
                    "prompt": "Changed prompt",
                    "condition": { "kind": "calendar", "lookAheadMinutes": 120, "timezone": "America/New_York" },
                    "everyMinutes": 15
                }));
            }
            let change = || async {
                match &update {
                    Some(update) => service.update(update.clone()).await,
                    None => service.create(input.clone()).await,
                }
            };
            let before = store.list(BOT).await.unwrap();
            authority.admitted.store(false, Ordering::SeqCst);
            authority.armed.store(true, Ordering::SeqCst);
            let refused = change().await.unwrap_err();
            assert!(refused.message.contains("Source revoked"), "{action}:{stage}: {refused}");
            authority.restore();
            assert_eq!(store.list(BOT).await.unwrap(), before, "{action}:{stage}");
            let disk = store_at(f.root.clone(), f.now.clone());
            assert_eq!(disk.list(BOT).await.unwrap(), before, "{action}:{stage}");
            assert!(!authority.staged(), "{action}:{stage}: the refused file is removed");

            let accepted = change().await.unwrap();
            assert_eq!(accepted.name, if action == "update" { "Revoked edit" } else { "Original" });
            assert_eq!(change().await.unwrap(), accepted, "{action}:{stage}: the replay is stable");
        }
    }
}

/// ts: a source revoked after a successful Calendar read cannot advance its baseline or lose the initial owed event
#[tokio::test]
async fn a_source_revoked_after_a_successful_calendar_read_cannot_advance_its_baseline() {
    let f = Fixture::new(true);
    let authority = Authority::new(&f.root);
    let mut ports = f.ports();
    ports.authorize = authority.authorize(|authority| {
        if authority.is_armed() {
            assert!(authority.staged());
            authority.revoke("source revoked before baseline publication");
        }
        Box::pin(async {})
    });
    let service = create_bot_connector_watch_service(ports);
    let (_, view) = f.create(&service).await;
    let watches = f.watches(&service);
    let before = f.store.list(BOT).await.unwrap();
    authority.armed.store(true, Ordering::SeqCst);
    let refused = watches.check_now(BOT, &view.id).await.unwrap_err();
    assert!(refused.contains("revoked"), "{refused}");
    assert_eq!(f.store.list(BOT).await.unwrap(), before);
    assert!(f.pending_event_ids().is_empty());
    assert_eq!(authority.released.load(Ordering::SeqCst), 2, "the create and abandoned read leases are released");

    authority.restore();
    assert_eq!(watches.check_now(BOT, &view.id).await.unwrap(), BotWatchOutcome::Changed);
    assert_eq!(f.pending_event_ids().len(), 1);
    assert_eq!(watches.check_now(BOT, &view.id).await.unwrap(), BotWatchOutcome::NoChange);
    assert_eq!(f.pending_event_ids().len(), 1);
    watches.dispose();
}

/// Only a refusal the connector layer itself made turns the watch off or is shown as it is. A failed
/// read is tried again later, and its text, which may come from the provider, stays private.
#[tokio::test]
async fn a_refused_source_pauses_its_watch_and_a_failed_read_does_not() {
    let f = Fixture::new(false);
    let failing = |failure: BotConnectorWatchError| {
        let mut ports = f.ports();
        ports.with_port = Arc::new(move |_, _, _, _| {
            let failure = failure.clone();
            Box::pin(async move { Err(failure) })
        });
        create_bot_connector_watch_service(ports)
    };
    f.create(&f.make()).await;
    let routine = f.routine().await;
    let read = failing("provider said private-account-id".to_owned().into());
    let BotWatchCheck::Err { error, pause, skipped } = read.check(routine.clone(), AbortSignal::new()).await else {
        panic!("a failed check")
    };
    assert!(!pause && !skipped);
    assert!(!error.contains("private-account-id"), "{error}");
    let refusal = failing(BotConnectorWatchError::capability_denied("Allow Mail for this Bot again."));
    let BotWatchCheck::Err { error, pause, skipped } = refusal.check(routine, AbortSignal::new()).await else {
        panic!("a refused check")
    };
    assert!(pause && !skipped);
    assert_eq!(error, "Allow Mail for this Bot again.");
}

/// Receipts saved by the TypeScript app replay here: each digest hashes the same JSON text.
#[tokio::test]
async fn a_request_saved_by_the_typescript_app_replays_by_its_digest() {
    let f = Fixture::new(false);
    let service = f.make();
    let (input, view) = f.create(&service).await;
    let text = |value: &str| value.to_owned();
    let choice = input.get("sourceChoiceId").and_then(Value::as_str).map(text).unwrap();
    let create = format!(
        r#"{{"name":"Project mail","prompt":"Summarize project updates.","condition":{{"kind":"email","unreadOnly":false}},"everyMinutes":15,"sourceChoiceId":"{choice}"}}"#
    );
    assert_eq!(f.routine().await.connector.unwrap().create_digest, sha256_bytes(create.as_bytes()));
    let mutation = nonce();
    let run = json!({
        "botId": BOT,
        "id": view.id.clone(),
        "expectedRevision": view.revision.clone(),
        "mutationId": mutation.clone()
    });
    service.run_now(run).await.unwrap();
    let run = format!(
        r#"{{"action":"run","botId":"{BOT}","id":"{}","expectedRevision":"{}","mutationId":"{mutation}"}}"#,
        view.id, view.revision
    );
    let receipts = f.routine().await.connector.unwrap().mutations;
    assert_eq!(receipts[0].digest, sha256_bytes(run.as_bytes()));
}

/// A connector scope belongs to the work inside it, not to the thread that runs it.
#[tokio::test]
async fn a_connector_scope_never_reaches_other_work_on_the_same_thread() {
    let scoped = |server: &'static str| async move {
        run_inventory_scope(server, async {
            for _ in 0..3 {
                assert_eq!(bot_connector_inventory_server().as_deref(), Some(server));
                tokio::task::yield_now().await;
            }
            let blocking = run_blocking_scoped(|_| bot_connector_inventory_server()).await?;
            assert_eq!(blocking.as_deref(), Some(server), "blocking work keeps its caller's scope");
            Ok::<_, String>(())
        })
        .await
        .unwrap();
    };
    let outside = async {
        for _ in 0..4 {
            assert_eq!(bot_connector_inventory_server(), None);
            tokio::task::yield_now().await;
        }
    };
    futures_util::join!(scoped("one"), outside, scoped("two"));
}
