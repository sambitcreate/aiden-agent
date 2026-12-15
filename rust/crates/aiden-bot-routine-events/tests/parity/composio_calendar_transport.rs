//! port-of: main/services/bot-routine-events/composio-calendar-transport.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::composio_calendar_contract::verify_calendar_contract;
use aiden_bot_routine_events::composio_calendar_host_port::{
    ComposioCalendarHostTransport, ComposioCalendarTransportContext, composio_calendar_host_transport,
};
use aiden_bot_routine_events::composio_calendar_transport::create_composio_calendar_transport;
use aiden_bot_routine_events::connector_types::ComposioCalendarContract;
use aiden_bot_routine_events::connector_watch_composio::{ComposioCalendarRead, ComposioCalendarReadPort};
use aiden_bot_routine_events::connector_watch_startup::install_electron_connector_watch_transport;
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Value, json};
use tokio::sync::Semaphore;

use crate::support::{synthetic_calendar_executor, synthetic_calendar_metadata, synthetic_calendar_schemas};

struct Hold {
    started: Semaphore,
    release: Semaphore,
}

impl Hold {
    fn new() -> Arc<Self> {
        Arc::new(Self { started: Semaphore::new(0), release: Semaphore::new(0) })
    }
    async fn started(&self) {
        self.started.acquire().await.unwrap().forget();
    }
    fn release(&self) {
        self.release.add_permits(1);
    }
    async fn wait_release(&self) {
        self.release.acquire().await.unwrap().forget();
    }
}

struct Control {
    searches: AtomicUsize,
    schemas: AtomicUsize,
    executions: Mutex<Vec<ComposioCalendarRead>>,
    response: Mutex<Value>,
    metadata: Mutex<Vec<BotMcpRemoteTool>>,
    active: AtomicBool,
    on_schemas: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    hold: Mutex<Option<Arc<Hold>>>,
}

struct Fixture {
    context: ComposioCalendarTransportContext,
    control: Arc<Control>,
    expected: ComposioCalendarContract,
}

fn request() -> ComposioCalendarRead {
    ComposioCalendarRead::ListEvents {
        account_id: "explicit-account".to_owned(),
        calendar_id: "explicit@example.test".to_owned(),
        time_min: "2026-11-04T15:00:00Z".to_owned(),
        time_max: "2026-11-04T16:00:00Z".to_owned(),
        timezone: "UTC".to_owned(),
        page_token: None,
    }
}

fn compute_expected(metadata: &[BotMcpRemoteTool], response: &Value) -> ComposioCalendarContract {
    verify_calendar_contract(metadata, response, None).unwrap().contract
}

fn fixture() -> Fixture {
    let metadata = synthetic_calendar_metadata();
    let response = synthetic_calendar_schemas();
    let expected = compute_expected(&metadata, &response);
    let control = Arc::new(Control {
        searches: AtomicUsize::new(0),
        schemas: AtomicUsize::new(0),
        executions: Mutex::new(Vec::new()),
        response: Mutex::new(response),
        metadata: Mutex::new(metadata),
        active: AtomicBool::new(true),
        on_schemas: Mutex::new(None),
        hold: Mutex::new(None),
    });
    let assert_current: aiden_bot_routine_events::runtime_scope::CheckFn = {
        let control = control.clone();
        Arc::new(move || {
            let control = control.clone();
            Box::pin(
                async move { if control.active.load(Ordering::SeqCst) { Ok(()) } else { Err("revoked".to_owned()) } },
            )
        })
    };
    let get_schemas: aiden_bot_routine_events::composio_calendar_host_port::HostSchemasFn = {
        let control = control.clone();
        Arc::new(move |_session_id| {
            let control = control.clone();
            Box::pin(async move {
                control.schemas.fetch_add(1, Ordering::SeqCst);
                let hook = control.on_schemas.lock().unwrap().clone();
                if let Some(hook) = hook {
                    hook();
                }
                let hold = control.hold.lock().unwrap().clone();
                if let Some(hold) = hold {
                    hold.started.add_permits(1);
                    hold.wait_release().await;
                }
                Ok::<Value, String>(control.response.lock().unwrap().clone())
            })
        })
    };
    let execute: aiden_bot_routine_events::composio_calendar_host_port::HostExecuteFn = {
        let control = control.clone();
        Arc::new(move |read, _session_id| {
            let control = control.clone();
            Box::pin(async move {
                control.executions.lock().unwrap().push(read.clone());
                Ok::<Value, String>(synthetic_calendar_executor(&read, json!({ "items": [] }), None))
            })
        })
    };
    let current_accounts: aiden_bot_routine_events::composio_calendar_host_port::HostAccountsFn = {
        let control = control.clone();
        Arc::new(move || {
            let control = control.clone();
            Box::pin(async move {
                control.searches.fetch_add(1, Ordering::SeqCst);
                Err("Search cannot run in the background".to_owned())
            })
        })
    };
    let live_metadata = control.clone();
    let context = ComposioCalendarTransportContext {
        phase: "background".to_owned(),
        metadata: Arc::new(move || live_metadata.metadata.lock().unwrap().clone()),
        signal: AbortSignal::new(),
        assert_current,
        get_schemas,
        execute,
        current_accounts,
    };
    Fixture { context, control, expected }
}

impl Fixture {
    fn counts(&self) -> (usize, usize) {
        (self.control.searches.load(Ordering::SeqCst), self.control.schemas.load(Ordering::SeqCst))
    }
    fn executions(&self) -> usize {
        self.control.executions.lock().unwrap().len()
    }
}

/// ts: Electron startup installs one lazy transport without file, credential, network or child-process work
#[tokio::test]
async fn electron_startup_installs_one_lazy_transport_without_file_credential_network_or_child_process_work() {
    let f = fixture();
    install_electron_connector_watch_transport(false).unwrap();
    assert!(composio_calendar_host_transport().is_none(), "unsupported hosts install nothing");
    install_electron_connector_watch_transport(true).unwrap();
    let installed = composio_calendar_host_transport().expect("installed transport");
    install_electron_connector_watch_transport(true).unwrap();
    let again = composio_calendar_host_transport().expect("installed transport");
    assert!(Arc::ptr_eq(&installed, &again), "repeated startup preserves the exact transport");
    assert_eq!(f.counts(), (0, 0));
    assert_eq!(f.executions(), 0);
    let ready = installed.prepare(&f.context, Some(&f.expected)).await.unwrap();
    ready.port.read(&request(), &f.context.signal).await.unwrap();
    assert_eq!(f.executions(), 1, "the registered transport still performs the admitted fixed read when requested");
    assert_eq!(f.counts(), (0, 2));
}

/// ts: background prepare/read revalidates fixed schemas and never Search
#[tokio::test]
async fn background_prepare_read_revalidates_fixed_schemas_and_never_search() {
    let f = fixture();
    let transport = create_composio_calendar_transport();
    let ready = transport.prepare(&f.context, Some(&f.expected)).await.unwrap();
    ready.port.assert_current(&request(), &f.context.signal).await.unwrap();
    ready.port.read(&request(), &f.context.signal).await.unwrap();
    let mut page = request();
    if let ComposioCalendarRead::ListEvents { page_token, .. } = &mut page {
        *page_token = Some("opaque-exact-next-page".to_owned());
    }
    ready.port.read(&page, &f.context.signal).await.unwrap();
    assert_eq!(f.counts(), (0, 3));
    assert_eq!(f.executions(), 2);
    let executions = f.control.executions.lock().unwrap();
    let second = &executions[1];
    assert!(
        matches!(second, ComposioCalendarRead::ListEvents { page_token: Some(token), .. } if token == "opaque-exact-next-page")
    );
}

/// ts: background without accepted contract and schema drift cannot execute
#[tokio::test]
async fn background_without_accepted_contract_and_schema_drift_cannot_execute() {
    let f = fixture();
    let transport = create_composio_calendar_transport();
    assert!(transport.prepare(&f.context, None).await.is_err());
    assert_eq!(f.counts().1, 0);
    let ready = transport.prepare(&f.context, Some(&f.expected)).await.unwrap();
    let mut response = f.control.response.lock().unwrap().clone();
    let schema = response
        .as_object_mut()
        .and_then(|root| root.get_mut("data"))
        .and_then(|data| data.as_object_mut())
        .and_then(|data| data.get_mut("tool_schemas"))
        .and_then(|schemas| schemas.as_object_mut())
        .and_then(|schemas| schemas.get_mut("GOOGLECALENDAR_EVENTS_LIST"))
        .and_then(|tool| tool.as_object_mut())
        .and_then(|tool| tool.get_mut("output_schema"))
        .and_then(|output| output.as_object_mut())
        .and_then(|output| output.get_mut("properties"))
        .and_then(|properties| properties.as_object_mut())
        .and_then(|properties| properties.get_mut("error"))
        .unwrap();
    *schema = json!({ "type": "string", "maxLength": 5 });
    *f.control.response.lock().unwrap() = response;
    assert!(ready.port.read(&request(), &f.context.signal).await.is_err());
    assert_eq!(f.executions(), 0);
}

/// ts: revocation after awaited schema verification stops execution
#[tokio::test]
async fn revocation_after_awaited_schema_verification_stops_execution() {
    let f = fixture();
    let ready = create_composio_calendar_transport().prepare(&f.context, Some(&f.expected)).await.unwrap();
    let control = f.control.clone();
    let control_for_hook = f.control.clone();
    *control.on_schemas.lock().unwrap() = Some(Arc::new(move || {
        control_for_hook.active.store(false, Ordering::SeqCst);
    }));
    let error = ready.port.read(&request(), &f.context.signal).await.unwrap_err();
    assert!(error.contains("revoked"), "{error}");
    assert_eq!(f.executions(), 0);
}

/// ts: page cancellation during a noncooperative schema read cannot later execute
#[tokio::test]
async fn page_cancellation_during_a_noncooperative_schema_read_cannot_later_execute() {
    let f = fixture();
    let ready = create_composio_calendar_transport().prepare(&f.context, Some(&f.expected)).await.unwrap();
    let hold = Hold::new();
    *f.control.hold.lock().unwrap() = Some(hold.clone());
    let controller = AbortSignal::new();
    let page = request();
    let pending = ready.port.read(&page, &controller);
    tokio::pin!(pending);
    let started = hold.started();
    tokio::pin!(started);
    tokio::select! {
        _ = &mut started => {},
        result = &mut pending => panic!("read finished before schema hold: {:?}", result),
    }
    controller.abort("cancelled");
    let result = tokio::select! {
        result = &mut pending => result,
        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("read did not cancel"),
    };
    assert!(result.is_err());
    hold.release();
    tokio::task::yield_now().await;
    assert_eq!(f.executions(), 0);
}

/// ts: foreground prepare still requires current source admission before fixed schema I/O
#[tokio::test]
async fn foreground_prepare_still_requires_current_source_admission_before_fixed_schema_io() {
    let mut f = fixture();
    f.context.phase = "foreground".to_owned();
    f.context.assert_current = Arc::new(|| Box::pin(async { Err("no current source admission".to_owned()) }));
    assert!(create_composio_calendar_transport().prepare(&f.context, None).await.is_err());
    assert_eq!(f.counts().1, 0);
    assert_eq!(f.executions(), 0);
}

/// ts: transport enforces declared upstream output even when the critical Calendar fields are plausible
#[tokio::test]
async fn transport_enforces_declared_upstream_output_even_when_the_critical_calendar_fields_are_plausible() {
    let f = fixture();
    let mut response = f.control.response.lock().unwrap().clone();
    let schema = response
        .as_object_mut()
        .and_then(|root| root.get_mut("data"))
        .and_then(|data| data.as_object_mut())
        .and_then(|data| data.get_mut("tool_schemas"))
        .and_then(|schemas| schemas.as_object_mut())
        .and_then(|schemas| schemas.get_mut("GOOGLECALENDAR_EVENTS_LIST"))
        .and_then(|tool| tool.as_object_mut())
        .and_then(|tool| tool.get_mut("output_schema"))
        .and_then(|output| output.as_object_mut())
        .and_then(|output| output.get_mut("properties"))
        .and_then(|properties| properties.as_object_mut())
        .and_then(|properties| properties.get_mut("items"))
        .unwrap();
    *schema = json!({ "type": "string" });
    let expected = compute_expected(&(f.context.metadata)(), &response);
    *f.control.response.lock().unwrap() = response;
    let ready = create_composio_calendar_transport().prepare(&f.context, Some(&expected)).await.unwrap();
    assert!(ready.port.read(&request(), &f.context.signal).await.is_err());
    assert_eq!(f.executions(), 1);
}

/// ts: unsafe executor output is refused at preparation before any executor call
#[tokio::test]
async fn unsafe_executor_output_is_refused_at_preparation_before_any_executor_call() {
    let mut f = fixture();
    f.context.phase = "foreground".to_owned();
    f.control.metadata.lock().unwrap()[2].output_schema = Some(json!({
        "type": "object",
        "properties": { "data": { "type": "string", "pattern": "(a+)+$" } }
    }));
    assert!(create_composio_calendar_transport().prepare(&f.context, None).await.is_err());
    assert_eq!(f.executions(), 0);
}

/// ts: production output validation rejects an executor root that violates its declared schema
#[tokio::test]
async fn production_output_validation_rejects_an_executor_root_that_violates_its_declared_schema() {
    let f = fixture();
    let execute: aiden_bot_routine_events::composio_calendar_host_port::HostExecuteFn =
        Arc::new(move |read, _session_id| {
            Box::pin(async move {
                let mut value = synthetic_calendar_executor(&read, json!({ "items": [] }), None);
                value.as_object_mut().unwrap().insert("unexpected_output", Value::Bool(true));
                Ok(value)
            })
        });
    let mut context = f.context.clone();
    context.execute = execute;
    let ready = create_composio_calendar_transport().prepare(&context, Some(&f.expected)).await.unwrap();
    assert!(ready.port.read(&request(), &context.signal).await.is_err());
}

/// ts: background binding refuses absent-to-declared output source drift before executor I/O
#[tokio::test]
async fn background_binding_refuses_absent_to_declared_output_source_drift_before_executor_io() {
    let f = fixture();
    f.control.metadata.lock().unwrap()[2].output_schema = None;
    let response = f.control.response.lock().unwrap().clone();
    let fallback = compute_expected(&(f.context.metadata)(), &response);
    let ready = create_composio_calendar_transport().prepare(&f.context, Some(&fallback)).await.unwrap();
    *f.control.metadata.lock().unwrap() = synthetic_calendar_metadata();
    assert!(ready.port.read(&request(), &f.context.signal).await.is_err());
    assert_eq!(f.executions(), 0);
}
