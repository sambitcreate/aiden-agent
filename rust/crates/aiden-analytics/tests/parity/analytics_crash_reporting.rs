//! port-of: main/services/analytics/analytics-crash-reporting.test.ts
//!
//! Real sanitizing, consent and pending-crash files, through a fake transport, across simulated
//! exits and relaunches: each `launch()` is a new process sharing only the settings and the run
//! directory.

use std::any::Any;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_analytics::crash::{PENDING_CRASH_FILE, RUN_MARKER_FILE};
use aiden_analytics::sanitize::ErrorInput;
use aiden_analytics::service::{
    AnalyticsService, AnalyticsStateStore, IntervalScheduler, ServiceOptions, StoreError, TransportFactory,
};
use aiden_analytics::transport::LogTransport;
use aiden_analytics::{AnalyticsMessage, AnalyticsState, ServiceTransport, SuperProperties, validate_outgoing_event};
use aiden_core::{EnvSnapshot, FakeClock};
use aiden_json::{Value, json};
use aiden_testkit::TempRoot;

const APP_ROOT: &str = "/Applications/Aiden.app/Contents/Resources/app.asar";
const NOTICE: &str = "2026-10-01T00:00:00.000Z";
const FIXED_NOW: i64 = 1_793_361_600_000;

fn allowed() -> AnalyticsState {
    AnalyticsState {
        enabled: true,
        notice_shown_at: Some(NOTICE.into()),
        last_version: Some("1.40.0".into()),
        ..AnalyticsState::default()
    }
}

fn sup() -> SuperProperties {
    SuperProperties {
        app_version: "1.40.0".into(),
        platform: "darwin".into(),
        arch: "arm64".into(),
        os_major: 26,
        surface: "desktop".into(),
        channel: "release".into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendResult {
    Ok,
    Fail,
    Hang,
    Reject,
}

struct Store {
    stored: Arc<Mutex<AnalyticsState>>,
}

impl AnalyticsStateStore for Store {
    fn read(&self) -> Result<AnalyticsState, StoreError> {
        Ok(self.stored.lock().unwrap().clone())
    }
    fn update(
        &self,
        mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
        _is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsState, StoreError> {
        let next = mutate(self.stored.lock().unwrap().clone());
        *self.stored.lock().unwrap() = next.clone();
        Ok(next)
    }
}

struct NoTicks;

impl IntervalScheduler for NoTicks {
    fn start(&self, _callback: Box<dyn Fn() + Send + Sync>, _interval_ms: u64) {}
    fn stop(&self) {}
}

#[derive(Debug, Default)]
struct Gate {
    open: Mutex<bool>,
    opened: std::sync::Condvar,
}

impl Gate {
    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
    }
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

struct Shared {
    network: Arc<Mutex<Vec<AnalyticsMessage>>>,
    queued: Arc<Mutex<Vec<AnalyticsMessage>>>,
    result: Arc<Mutex<SendResult>>,
    hang_gate: Arc<Gate>,
    open: AtomicBool,
}

impl ServiceTransport for Shared {
    fn capture(&self, message: AnalyticsMessage) {
        if self.open.load(Ordering::SeqCst) {
            self.queued.lock().unwrap().push(message);
        }
    }
    fn revoke_queue(&self) {
        self.open.store(false, Ordering::SeqCst);
        self.queued.lock().unwrap().clear();
    }
    fn capture_opt_out(&self, message: AnalyticsMessage) {
        self.network.lock().unwrap().push(message);
    }
    fn capture_now(&self, message: AnalyticsMessage) -> bool {
        self.capture_now_begin(message)()
    }
    fn capture_now_begin(&self, message: AnalyticsMessage) -> Box<dyn FnOnce() -> bool + Send> {
        if !self.open.load(Ordering::SeqCst) {
            return Box::new(|| false);
        }
        let result = *self.result.lock().unwrap();
        let gate = Arc::clone(&self.hang_gate);
        let network = Arc::clone(&self.network);
        match result {
            SendResult::Hang => Box::new(move || {
                gate.wait();
                false
            }),
            SendResult::Reject => Box::new(|| panic!("transport broke")),
            SendResult::Fail => Box::new(|| false),
            SendResult::Ok => Box::new(move || {
                network.lock().unwrap().push(message);
                true
            }),
        }
    }
    fn flush(&self) {
        let mut queued = self.queued.lock().unwrap();
        self.network.lock().unwrap().extend(queued.drain(..));
    }
    fn shutdown(&self, _timeout: Duration) {
        self.flush();
        self.open.store(false, Ordering::SeqCst);
    }
    fn discard(&self) {
        self.open.store(false, Ordering::SeqCst);
        self.queued.lock().unwrap().clear();
    }
}

type LogFn = Box<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct Overrides {
    env: Vec<(&'static str, &'static str)>,
    keyless: bool,
    super_properties: Option<SuperProperties>,
    run_directory: Option<PathBuf>,
    read_state: Option<ReadState>,
    log: Option<LogFn>,
    transport: Option<Box<dyn Fn() -> Arc<dyn ServiceTransport> + Send + Sync>>,
}

#[derive(Clone, Debug)]
enum ReadState {
    Value(Option<AnalyticsState>),
    Panic,
}

struct Device {
    _root: TempRoot,
    directory: PathBuf,
    stored: Arc<Mutex<AnalyticsState>>,
    network: Arc<Mutex<Vec<AnalyticsMessage>>>,
    queued: Arc<Mutex<Vec<AnalyticsMessage>>>,
    sending: Arc<Mutex<Vec<bool>>>,
    result: Arc<Mutex<SendResult>>,
    hang_gate: Arc<Gate>,
    ids: Arc<aiden_testkit::SequentialIds>,
}

impl Device {
    fn new(root: TempRoot, initial: AnalyticsState) -> Self {
        let directory = root.path().join("device");
        std::fs::create_dir_all(&directory).unwrap();
        Self {
            _root: root,
            directory,
            stored: Arc::new(Mutex::new(initial)),
            network: Arc::default(),
            queued: Arc::default(),
            sending: Arc::default(),
            result: Arc::new(Mutex::new(SendResult::Ok)),
            hang_gate: Arc::new(Gate::default()),
            ids: Arc::new(aiden_testkit::SequentialIds::new(0, 0)),
        }
    }

    fn launch(&self, overrides: Overrides) -> AnalyticsService {
        let stored = Arc::clone(&self.stored);
        let sending = Arc::clone(&self.sending);
        let default_factory = {
            let network = Arc::clone(&self.network);
            let queued = Arc::clone(&self.queued);
            let result = Arc::clone(&self.result);
            let hang_gate = Arc::clone(&self.hang_gate);
            Box::new(move || {
                let transport = Shared {
                    network: Arc::clone(&network),
                    queued: Arc::clone(&queued),
                    result: Arc::clone(&result),
                    hang_gate: Arc::clone(&hang_gate),
                    open: AtomicBool::new(true),
                };
                Ok(Arc::new(transport) as Arc<dyn ServiceTransport>)
            }) as TransportFactory
        };
        let create_transport: Option<TransportFactory> = if let Some(factory) = overrides.transport {
            Some(Box::new(move || Ok(factory())))
        } else if overrides.keyless {
            None
        } else {
            Some(default_factory)
        };
        let read_state_sync = match overrides.read_state {
            Some(ReadState::Panic) => Some(Box::new(|| -> Option<AnalyticsState> { panic!("settings unreadable") })
                as Box<dyn Fn() -> Option<AnalyticsState> + Send + Sync>),
            Some(ReadState::Value(value)) => {
                Some(Box::new(move || value.clone()) as Box<dyn Fn() -> Option<AnalyticsState> + Send + Sync>)
            }
            None => {
                let stored = Arc::clone(&self.stored);
                Some(Box::new(move || Some(stored.lock().unwrap().clone()))
                    as Box<dyn Fn() -> Option<AnalyticsState> + Send + Sync>)
            }
        };
        AnalyticsService::new(ServiceOptions {
            store: Box::new(Store { stored }),
            env: EnvSnapshot::from_pairs(overrides.env),
            create_transport,
            super_properties: overrides.super_properties.unwrap_or_else(sup),
            app_roots: vec![APP_ROOT.to_owned()],
            run_directory: overrides.run_directory.unwrap_or_else(|| self.directory.clone()),
            is_builtin_provider: Box::new(|_| false),
            clock: Arc::new(FakeClock::new(FIXED_NOW)),
            ids: Arc::clone(&self.ids) as Arc<dyn aiden_core::IdSource>,
            local_offset_ms: None,
            scheduler: Box::new(NoTicks),
            log: overrides.log.map(|log| Box::new(log) as Box<dyn Fn(&str) + Send + Sync>),
            on_sending_changed: Some(Box::new(move |value| sending.lock().unwrap().push(value))),
            read_state_sync,
            uptime_seconds: Some(Box::new(|| 90.0)),
        })
    }

    fn crashes(&self) -> Vec<AnalyticsMessage> {
        let mut all = self.network.lock().unwrap().clone();
        all.extend(self.queued.lock().unwrap().iter().cloned());
        all.into_iter().filter(|message| message.event == "$exception" || message.event == "app_crashed").collect()
    }
    fn pending_file(&self) -> PathBuf {
        self.directory.join(PENDING_CRASH_FILE)
    }
    fn has_pending(&self) -> bool {
        self.pending_file().exists()
    }
    fn has_marker(&self) -> bool {
        self.directory.join(RUN_MARKER_FILE).exists()
    }
    fn set_result(&self, result: SendResult) {
        *self.result.lock().unwrap() = result;
        if result != SendResult::Hang {
            self.hang_gate.open();
        }
    }
    fn forget_network(&self) {
        self.network.lock().unwrap().clear();
        self.queued.lock().unwrap().clear();
    }
    fn pending_id(&self) -> String {
        let text = std::fs::read_to_string(self.pending_file()).unwrap();
        let value = aiden_json::parse(&text).unwrap();
        value.get("id").unwrap().as_str().unwrap().to_owned()
    }
}

fn fatal_error(message: &str) -> Arc<dyn Any + Send + Sync> {
    Arc::new(ErrorInput::error(
        "RangeError",
        message,
        format!("RangeError: {message}\n    at boot ({APP_ROOT}/build/main/index.js:5:2)"),
    ))
}

fn fatal_event() -> aiden_analytics::crash::CrashDiagnosticEvent {
    aiden_analytics::crash::CrashDiagnosticEvent {
        event: "uncaught-exception".into(),
        fields: json!({ "origin": "uncaughtException" }).as_object().cloned(),
    }
}

fn detail(
    raw: Option<Arc<dyn Any + Send + Sync>>,
    during_shutdown: bool,
) -> aiden_analytics::crash::CrashDiagnosticDetail {
    aiden_analytics::crash::CrashDiagnosticDetail { raw_error: raw, during_shutdown }
}

fn event(name: &str, fields: Option<Value>) -> aiden_analytics::crash::CrashDiagnosticEvent {
    aiden_analytics::crash::CrashDiagnosticEvent {
        event: name.into(),
        fields: fields.and_then(|value| value.as_object().cloned()),
    }
}

fn exception_values(message: &AnalyticsMessage) -> Vec<String> {
    message
        .properties
        .get("$exception_list")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.get("value").unwrap().as_str().unwrap().to_owned())
        .collect()
}

fn prop<'a>(message: &'a AnalyticsMessage, key: &str) -> Option<&'a Value> {
    message.properties.get(key)
}

/// ts: a fatal crash reaches disk first, goes out at once, and leaves no record once acknowledged
#[test]
fn a_fatal_crash_reaches_disk_first_goes_out_at_once_and_leaves_no_record_once_acknowledged() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    d.forget_network();
    d.set_result(SendResult::Hang);

    service.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );

    // Synchronously on disk: the process may not live to the next tick.
    assert!(d.has_pending());
    assert!(!std::fs::read_to_string(d.pending_file()).unwrap().contains("/Applications"));

    d.set_result(SendResult::Ok);
    service.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    service.settle();

    let network = d.network.lock().unwrap().clone();
    let sent = network.last().unwrap();
    assert_eq!(sent.event, "$exception");
    assert_eq!(prop(sent, "level"), Some(&Value::from("fatal")));
    assert_eq!(prop(sent, "source"), Some(&Value::from("main")));
    assert_eq!(prop(sent, "process_type"), Some(&Value::from("browser")));
    assert_eq!(prop(sent, "origin"), Some(&Value::from("uncaught_exception")));
    assert_eq!(prop(sent, "uptime_bucket"), Some(&Value::from("1-10m")));
    assert_eq!(prop(sent, "$process_person_profile"), Some(&Value::Bool(false)));
    assert!(!d.has_pending());
}

/// ts: a rejection that does end the process, under Node's throw mode, keeps its origin on the fatal report
#[test]
fn a_rejection_that_does_end_the_process_keeps_its_origin_on_the_fatal_report() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    d.forget_network();

    service.handle_diagnostic_event(
        &event("uncaught-exception", Some(json!({ "origin": "unhandledRejection" }))),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    service.settle();

    let network = d.network.lock().unwrap().clone();
    assert_eq!(prop(&network[0], "origin"), Some(&Value::from("unhandled_rejection")));
    assert_eq!(prop(&network[0], "level"), Some(&Value::from("fatal")));
}

/// ts: a main-process rejection the app survives is an error, sanitized, with nothing left for the next launch
#[test]
fn a_main_process_rejection_the_app_survives_is_an_error_sanitized_with_nothing_left_for_the_next_launch() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.begin_run();
    service.start();
    d.forget_network();

    let reason: Arc<dyn Any + Send + Sync> = Arc::new(ErrorInput::error(
        "TypeError",
        "Summarise my divorce papers at /Users/jane/legal.pdf",
        format!(
            "TypeError: Summarise my divorce papers at /Users/jane/legal.pdf\n    at run ({APP_ROOT}/build/main/index.js:9:1)\n    at read (/Users/jane/x.js:1:1)"
        ),
    ));
    service.handle_diagnostic_event(&event("unhandled-rejection", None), Some(&detail(Some(reason.clone()), false)));
    service.settle();

    let crashes = d.crashes();
    assert_eq!(crashes.len(), 1);
    let report = &crashes[0];
    assert_eq!(prop(report, "level"), Some(&Value::from("error")));
    assert_eq!(prop(report, "source"), Some(&Value::from("main")));
    assert_eq!(prop(report, "origin"), Some(&Value::from("unhandled_rejection")));
    assert!(!d.has_pending());
    let sent = aiden_json::to_string(&Value::Object(report.properties.clone()));
    for leak in ["divorce", "jane", "legal.pdf"] {
        assert!(!sent.contains(leak), "{leak}");
    }
    assert!(validate_outgoing_event(&report.event, Some(&report.properties)).is_some());

    // Repeats of one rejection stop at the flood limit, like any non-fatal error.
    for _ in 0..5 {
        service
            .handle_diagnostic_event(&event("unhandled-rejection", None), Some(&detail(Some(reason.clone()), false)));
    }
    assert_eq!(d.crashes().len(), 3);
}

/// ts: the development debug log keeps a report's fields inside its 1,024-character line
#[test]
fn the_development_debug_log_keeps_a_reports_fields_inside_its_1024_character_line() {
    let d = Device::new(TempRoot::new(), allowed());
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let written = Arc::clone(&lines);
    let log_transport =
        Arc::new(LogTransport::new(Box::new(move |line: &str| written.lock().unwrap().push(line.to_owned()))));
    let made = Arc::clone(&log_transport);
    let service = d.launch(Overrides {
        transport: Some(Box::new(move || Arc::clone(&made) as Arc<dyn ServiceTransport>)),
        ..Overrides::default()
    });
    service.start();

    let frames: Vec<String> =
        (0..30).map(|index| format!("    at step{index} ({APP_ROOT}/build/main/index.js:{}:1)", index + 1)).collect();
    let error = ErrorInput::error(
        "RangeError",
        "Maximum call stack size exceeded",
        format!("RangeError: Maximum call stack size exceeded\n{}", frames.join("\n")),
    );
    service.handle_diagnostic_event(&event("unhandled-rejection", None), Some(&detail(Some(Arc::new(error)), false)));
    service.settle();

    let lines = lines.lock().unwrap();
    let line = lines.iter().find(|line| line.contains("$exception")).expect("a logged exception");
    assert!(line.len() > 1_024);
    let head = &line[..1_024];
    assert!(head.contains("\"source\":\"main\"") && head.contains("\"origin\":\"unhandled_rejection\""), "{head}");
}

/// ts: startup failing after capture began is kept as a fatal crash, and sent on the next launch
#[test]
fn startup_failing_after_capture_began_is_kept_as_a_fatal_crash_and_sent_on_the_next_launch() {
    let d = Device::new(
        TempRoot::new(),
        AnalyticsState { install_id: Some("0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b".into()), ..allowed() },
    );
    let crashed = d.launch(Overrides::default());
    crashed.begin_run();
    crashed.handle_diagnostic_event(
        &event("bootstrap-import-failed", None),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    assert!(d.has_pending());

    let next = d.launch(Overrides::default());
    next.begin_run();
    next.start();
    next.settle();

    assert_eq!(
        d.crashes()
            .iter()
            .map(|message| (
                message.event.clone(),
                prop(message, "level").and_then(Value::as_str).map(str::to_owned),
                prop(message, "origin").and_then(Value::as_str).map(str::to_owned)
            ))
            .collect::<Vec<_>>(),
        [("$exception".to_owned(), Some("fatal".to_owned()), Some("pending_crash".to_owned()))]
    );
    assert!(!d.has_pending());
}

/// ts: an older crash still waiting to be sent does not explain away the last run's native crash
#[test]
fn an_older_crash_still_waiting_to_be_sent_does_not_explain_away_the_last_runs_native_crash() {
    let d = Device::new(TempRoot::new(), allowed());
    let fatal_run = d.launch(Overrides::default());
    fatal_run.begin_run();
    fatal_run.start();
    d.set_result(SendResult::Fail);
    fatal_run.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    fatal_run.settle();
    assert!(d.has_pending());
    fatal_run.handle_diagnostic_event(&event("process-exit", None), None);
    d.forget_network();

    // Offline again, and this run dies with no JavaScript running.
    let native_run = d.launch(Overrides::default());
    native_run.begin_run();
    native_run.start();
    native_run.settle();
    d.forget_network();

    d.set_result(SendResult::Ok);
    let next = d.launch(Overrides::default());
    next.begin_run();
    next.start();
    next.settle();
    next.shutdown(None);

    let mut events: Vec<String> = d.crashes().iter().map(|message| message.event.clone()).collect();
    events.sort();
    assert_eq!(events, ["$exception", "app_crashed"]);
    let crashed = d.crashes().into_iter().find(|message| message.event == "app_crashed").unwrap();
    assert_eq!(prop(&crashed, "kind"), Some(&Value::from("unclean_exit")));
}

/// ts: a crash the process did not outlive is sent once on the next launch, as the version and time it happened
#[test]
fn a_crash_the_process_did_not_outlive_is_sent_once_on_the_next_launch_as_the_version_and_time_it_happened() {
    let d = Device::new(TempRoot::new(), allowed());
    let crashing = d.launch(Overrides::default());
    crashing.start();
    d.set_result(SendResult::Hang);
    crashing.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    let first_id = d.pending_id();
    d.set_result(SendResult::Ok);
    d.forget_network();

    // Exit without a clean quit, then relaunch on a newer version.
    let next = d.launch(Overrides {
        super_properties: Some(SuperProperties { app_version: "1.41.0".into(), ..sup() }),
        ..Overrides::default()
    });
    next.start();
    next.settle();

    let crashes = d.crashes();
    assert_eq!(crashes.len(), 1, "the unclean exit is already explained by the crash");
    assert_eq!(crashes[0].event, "$exception");
    assert_eq!(prop(&crashes[0], "origin"), Some(&Value::from("pending_crash")));
    assert_eq!(prop(&crashes[0], "app_version"), Some(&Value::from("1.40.0")));
    assert_eq!(crashes[0].uuid.as_deref(), Some(first_id.as_str()));
    assert_eq!(crashes[0].timestamp.as_deref(), Some("2026-10-30T12:00:00.000Z"));
    assert!(!d.has_pending());

    next.mark_clean_exit();
    d.forget_network();
    d.launch(Overrides::default()).start();
    assert!(d.crashes().is_empty());
}

/// ts: a crash that could not be sent waits for a launch that can, under the same event id
#[test]
fn a_crash_that_could_not_be_sent_waits_for_a_launch_that_can_under_the_same_event_id() {
    let d = Device::new(TempRoot::new(), allowed());
    let crashing = d.launch(Overrides::default());
    crashing.start();
    d.set_result(SendResult::Fail);
    crashing.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    crashing.settle();
    assert!(d.has_pending());
    let id = d.pending_id();

    let offline = d.launch(Overrides::default());
    offline.start();
    offline.settle();
    assert!(d.has_pending(), "still offline at this launch");
    assert!(d.crashes().is_empty());
    offline.handle_diagnostic_event(&event("process-exit", None), None);

    d.set_result(SendResult::Ok);
    let sent = d.launch(Overrides::default());
    sent.start();
    sent.settle();
    assert_eq!(d.crashes().iter().map(|message| message.uuid.clone()).collect::<Vec<_>>(), [Some(id)]);
    assert!(!d.has_pending());
}

/// ts: turning usage data off deletes a pending crash, and turning it back on never sends it
#[test]
fn turning_usage_data_off_deletes_a_pending_crash_and_turning_it_back_on_never_sends_it() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    d.set_result(SendResult::Hang);
    service.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    d.set_result(SendResult::Ok);
    assert!(d.has_pending());

    service.set_enabled(false, None).unwrap();
    assert!(!d.has_pending());

    d.forget_network();
    service.set_enabled(true, None).unwrap();
    service.mark_clean_exit();
    let next = d.launch(Overrides::default());
    next.start();
    next.settle();
    assert!(d.crashes().is_empty());
}

/// ts: a crash from before an opt-out is discarded unsent, by consent or by install id
#[test]
fn a_crash_from_before_an_opt_out_is_discarded_unsent_by_consent_or_by_install_id() {
    let off = Device::new(TempRoot::new(), allowed());
    let first = off.launch(Overrides::default());
    first.start();
    off.set_result(SendResult::Hang);
    first.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    off.set_result(SendResult::Ok);
    off.forget_network();

    // Settings changed behind the app: off at the next launch.
    off.stored.lock().unwrap().enabled = false;
    off.launch(Overrides::default()).start();
    assert!(!off.has_pending());
    assert!(off.network.lock().unwrap().is_empty());

    // A delete that failed leaves a record, but a new install id disowns it.
    let stale = Device::new(TempRoot::new(), allowed());
    let old = stale.launch(Overrides::default());
    old.start();
    stale.set_result(SendResult::Hang);
    old.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    stale.set_result(SendResult::Ok);
    stale.stored.lock().unwrap().install_id = None;
    stale.forget_network();

    let next = stale.launch(Overrides::default());
    next.start();
    next.settle();
    assert!(stale.crashes().into_iter().filter(|message| message.event == "$exception").collect::<Vec<_>>().is_empty());
    assert!(!stale.has_pending());
}

/// ts: the environment switches and a keyless build delete a pending crash unsent
#[test]
fn the_environment_switches_and_a_keyless_build_delete_a_pending_crash_unsent() {
    for overrides in [
        Overrides { env: vec![("DO_NOT_TRACK", "1")], ..Overrides::default() },
        Overrides { env: vec![("AIDEN_ANALYTICS", "0")], ..Overrides::default() },
        Overrides { keyless: true, ..Overrides::default() },
    ] {
        let d = Device::new(TempRoot::new(), allowed());
        let first = d.launch(Overrides::default());
        first.start();
        d.set_result(SendResult::Hang);
        first.handle_diagnostic_event(
            &fatal_event(),
            Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
        );
        d.set_result(SendResult::Ok);
        d.forget_network();

        d.launch(overrides).start();

        assert!(!d.has_pending());
        assert!(d.network.lock().unwrap().is_empty());
    }
}

/// ts: before the notice has been shown nothing is captured, kept or sent later
#[test]
fn before_the_notice_has_been_shown_nothing_is_captured_kept_or_sent_later() {
    let d = Device::new(TempRoot::new(), AnalyticsState { enabled: true, ..AnalyticsState::default() });
    let first = d.launch(Overrides::default());
    first.begin_run();
    first.start();

    first.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    first.handle_diagnostic_event(
        &event("renderer-process-gone", Some(json!({ "reason": "crashed", "exitCode": 1 }))),
        None,
    );
    first.handle_diagnostic_event(
        &event("renderer-global-error", None),
        Some(&detail(Some(Arc::new(json!({ "message": "x" }))), false)),
    );
    assert!(!d.has_pending());

    // Crash out of that run, then answer the notice in the next one.
    let second = d.launch(Overrides::default());
    second.start();
    second.mark_notice_shown(None, None).unwrap();
    second.settle();

    assert!(d.crashes().is_empty(), "a crash from before the notice is never reported");
    let mut all = d.network.lock().unwrap().clone();
    all.extend(d.queued.lock().unwrap().iter().cloned());
    let opened = all.into_iter().find(|message| message.event == "app_opened").expect("app_opened");
    assert_eq!(opened.properties.get("launch_kind"), Some(&Value::from("cold")), "nor is it hinted at");
}

/// ts: a fatal crash during startup is kept only under consent already saved, and activation sends it
#[test]
fn a_fatal_crash_during_startup_is_kept_only_under_consent_already_saved_and_activation_sends_it() {
    let consenting = Device::new(
        TempRoot::new(),
        AnalyticsState { install_id: Some("0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b".into()), ..allowed() },
    );
    let early = consenting.launch(Overrides::default());
    early.begin_run();
    early.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    assert!(consenting.has_pending());
    early.start();
    early.settle();
    assert_eq!(consenting.crashes().len(), 1);
    assert!(!consenting.has_pending());

    for state in [
        ReadState::Value(Some(AnalyticsState { enabled: true, ..AnalyticsState::default() })),
        ReadState::Value(Some(AnalyticsState {
            enabled: false,
            notice_shown_at: Some(NOTICE.into()),
            ..AnalyticsState::default()
        })),
        ReadState::Value(Some(allowed())),
        ReadState::Value(None),
    ] {
        let refused = Device::new(TempRoot::new(), allowed());
        let service = refused.launch(Overrides { read_state: Some(state.clone()), ..Overrides::default() });
        service.handle_diagnostic_event(
            &fatal_event(),
            Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
        );
        assert!(!refused.has_pending(), "{state:?}");
    }

    let environment = Device::new(
        TempRoot::new(),
        AnalyticsState { install_id: Some("0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b".into()), ..allowed() },
    );
    environment.launch(Overrides { env: vec![("DO_NOT_TRACK", "1")], ..Overrides::default() }).handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    assert!(!environment.has_pending());
}

/// ts: a run that ended without a quit is reported once; an orderly stop is not a crash
#[test]
fn a_run_that_ended_without_a_quit_is_reported_once_an_orderly_stop_is_not_a_crash() {
    let d = Device::new(TempRoot::new(), allowed());
    let first = d.launch(Overrides::default());
    first.begin_run();
    first.start();
    assert!(d.has_marker());
    d.forget_network();

    let second = d.launch(Overrides::default());
    second.begin_run();
    second.start();
    let unclean = d.crashes();
    assert_eq!(
        unclean.iter().map(|message| (message.event.clone(), prop(message, "kind").cloned())).collect::<Vec<_>>(),
        [("app_crashed".to_owned(), Some(Value::from("unclean_exit")))]
    );
    assert!(
        d.network.lock().unwrap().iter().any(|message| message.event == "app_crashed"),
        "flushed at once, not left in the queue"
    );
    d.forget_network();

    // A signal or an explicit exit ends the run through JavaScript.
    second.handle_diagnostic_event(&event("process-signal", Some(json!({ "signal": "SIGTERM" }))), None);
    assert!(!d.has_marker());

    let third = d.launch(Overrides::default());
    third.begin_run();
    third.start();
    third.handle_diagnostic_event(&event("process-exit", Some(json!({ "exitCode": 1 }))), None);
    assert!(!d.has_marker());
    d.launch(Overrides::default()).start();
    assert!(d.crashes().is_empty());
}

/// ts: process deaths are sent as app_crashed with only categorical fields
#[test]
fn process_deaths_are_sent_as_app_crashed_with_only_categorical_fields() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    d.forget_network();

    service.handle_diagnostic_event(
        &event("renderer-process-gone", Some(json!({ "reason": "oom", "exitCode": 137 }))),
        None,
    );
    service.handle_diagnostic_event(
        &event("child-process-gone", Some(json!({ "processType": "GPU", "reason": "crashed", "exitCode": 11 }))),
        None,
    );
    service.handle_diagnostic_event(
        &event("browser-tab-process-gone", Some(json!({ "reason": "crashed", "exitCode": 11 }))),
        None,
    );
    service.handle_diagnostic_event(&event("renderer-crash-loop", Some(json!({ "crashCount": 4 }))), None);
    service.handle_diagnostic_event(
        &event("renderer-process-gone", Some(json!({ "reason": "clean-exit", "exitCode": 0 }))),
        None,
    );
    service.handle_diagnostic_event(
        &event("renderer-process-gone", Some(json!({ "reason": "killed", "exitCode": 15 }))),
        Some(&detail(None, true)),
    );

    let queued = d.queued.lock().unwrap().clone();
    assert_eq!(
        queued
            .iter()
            .map(|message| (
                prop(message, "kind").cloned(),
                prop(message, "reason").cloned(),
                prop(message, "exit_code").cloned()
            ))
            .collect::<Vec<_>>(),
        [
            (Some(Value::from("renderer")), Some(Value::from("oom")), Some(Value::Number(137.0))),
            (Some(Value::from("gpu")), Some(Value::from("crashed")), Some(Value::Number(11.0))),
            (Some(Value::from("browser_tab")), Some(Value::from("crashed")), Some(Value::Number(11.0))),
            (Some(Value::from("renderer_loop")), None, None),
        ]
    );
    for message in queued.iter() {
        assert!(validate_outgoing_event(&message.event, Some(&message.properties)).is_some());
    }
}

/// ts: hostile renderer input is sanitized in main and passes the outgoing guard with nothing left in it
#[test]
fn hostile_renderer_input_is_sanitized_in_main_and_passes_the_outgoing_guard_with_nothing_left_in_it() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    d.forget_network();
    let secrets = [
        "/Users/jane.doe/Documents/taxes.pdf",
        "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
        "jane.doe@example.com",
        "my landlord refuses to fix the mould",
        "#/chats/1234/settings",
        "taxes.pdf",
        "chat:start",
    ];
    let raw = json!({
        "name": "jane.doe@example.com",
        "message": format!("IPC chat:start failed for \"{}\" with {} from {} ({}) at {}", secrets[3], secrets[1], secrets[0], secrets[2], secrets[4]),
        "stack": format!(
            "Error: {}\n    at {} ({}/build/renderer/app.js:1:1)\n    at sendTurn (file://{}/build/renderer/assets/index-Ab12.js:40:7)\n    at hook ({}:3:1)\n    at notes ({}/taxes.pdf:1:1)",
            secrets[3], secrets[3], APP_ROOT, APP_ROOT, secrets[0], APP_ROOT
        ),
        "route": secrets[4],
        "windowTitle": secrets[3],
        "args": [secrets[1]],
    });
    let raw = raw.as_object().unwrap().clone();
    service.handle_diagnostic_event(
        &event("renderer-global-error", None),
        Some(&detail(Some(Arc::new(Value::Object(raw))), false)),
    );

    let queued = d.queued.lock().unwrap().clone();
    let message = queued.first().expect("a report");
    assert_eq!(prop(message, "source"), Some(&Value::from("renderer")));
    assert_eq!(prop(message, "level"), Some(&Value::from("error")));
    assert_eq!(prop(message, "process_type"), Some(&Value::from("renderer")));
    let checked = validate_outgoing_event(&message.event, Some(&message.properties)).expect("passes");
    let serialized = aiden_json::to_string(&Value::Object(checked.clone()));
    for secret in secrets.iter().chain(["jane", "mould"].iter()) {
        assert!(!serialized.contains(secret), "leaked {secret}");
    }
    assert_eq!(exception_values(message), ["[message withheld]"]);
    assert!(serialized.contains("app:///build/renderer/assets/index-Ab12.js"));
    for key in ["route", "windowTitle", "args", "title"] {
        assert!(!checked.contains_key(key));
    }
}

/// ts: flood control: three of one renderer error, fatal repeats past that, twenty-five in all
#[test]
fn flood_control_three_of_one_renderer_error_fatal_repeats_past_that_twenty_five_in_all() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    d.forget_network();

    for _ in 0..40 {
        service.handle_diagnostic_event(
            &event("renderer-global-error", None),
            Some(&detail(Some(Arc::new(json!({ "name": "TypeError", "message": "Failed to fetch" }))), false)),
        );
    }
    assert_eq!(d.queued.lock().unwrap().len(), 3);

    for _ in 0..40 {
        service.handle_diagnostic_event(
            &fatal_event(),
            Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
        );
    }
    service.settle();
    assert_eq!(d.crashes().len(), 25);

    // The cap also stops the disk writes.
    let _ignored = std::fs::remove_file(d.pending_file());
    service.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    service.handle_diagnostic_event(
        &event("renderer-process-gone", Some(json!({ "reason": "crashed", "exitCode": 1 }))),
        None,
    );
    assert!(!d.has_pending());
    assert_eq!(d.crashes().len(), 25);
}

/// ts: reporting never throws, whatever fails underneath it
#[test]
fn reporting_never_throws_whatever_fails_underneath_it() {
    let d = Device::new(TempRoot::new(), allowed());
    let service =
        d.launch(Overrides { log: Some(Box::new(|_| panic!("the logger failed too"))), ..Overrides::default() });
    service.start();
    d.set_result(SendResult::Reject);

    let hostile: Arc<dyn Any + Send + Sync> = Arc::new(42u32);
    service.handle_diagnostic_event(&fatal_event(), Some(&detail(Some(hostile.clone()), false)));
    service.handle_diagnostic_event(&fatal_event(), Some(&detail(None, false)));
    service.handle_diagnostic_event(&event("renderer-global-error", None), Some(&detail(Some(hostile), false)));
    service.settle();

    let unwritable = Device::new(TempRoot::new(), allowed());
    let failing = unwritable.launch(Overrides {
        run_directory: Some(PathBuf::from("/nonexistent/aiden/analytics")),
        ..Overrides::default()
    });
    failing.start();
    failing.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );

    let broken = Device::new(TempRoot::new(), allowed());
    let no_state = broken.launch(Overrides { read_state: Some(ReadState::Panic), ..Overrides::default() });
    no_state.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
}

/// ts: a crash report still on its way cannot hold up quitting past the shutdown deadline
#[test]
fn a_crash_report_still_on_its_way_cannot_hold_up_quitting_past_the_shutdown_deadline() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    d.set_result(SendResult::Hang);
    service.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );

    // The hung transport means this call only returns because the deadline is enforced; the
    // pending record is kept for the next launch.
    service.shutdown(Some(Duration::from_millis(50)));
    assert!(d.has_pending(), "kept for the next launch");
}

/// ts: the renderer is told when raw errors may be sent, and start() settles the answer
#[test]
fn the_renderer_is_told_when_raw_errors_may_be_sent_and_start_settles_the_answer() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    assert!(!service.sends_error_details());
    let started = service.start_async();
    assert!(service.sends_error_details());
    started.wait();
    assert_eq!(*d.sending.lock().unwrap(), [true]);

    service.set_enabled(false, None).unwrap();
    assert!(!service.sends_error_details());
    assert_eq!(*d.sending.lock().unwrap(), [true, false]);

    let pending = Device::new(TempRoot::new(), AnalyticsState { enabled: true, ..AnalyticsState::default() });
    let noticed = pending.launch(Overrides::default());
    noticed.start();
    assert!(!noticed.sends_error_details());
    noticed.mark_notice_shown(None, None).unwrap();
    assert!(noticed.sends_error_details());
}

/// ts: a report after opt-out sends nothing, even if the renderer has not heard yet
#[test]
fn a_report_after_opt_out_sends_nothing_even_if_the_renderer_has_not_heard_yet() {
    let d = Device::new(TempRoot::new(), allowed());
    let service = d.launch(Overrides::default());
    service.start();
    service.set_enabled(false, None).unwrap();
    d.forget_network();

    service.handle_diagnostic_event(
        &event("renderer-global-error", None),
        Some(&detail(Some(Arc::new(json!({ "message": "x" }))), false)),
    );
    service.handle_diagnostic_event(
        &fatal_event(),
        Some(&detail(Some(fatal_error("Maximum call stack size exceeded")), false)),
    );
    service.handle_diagnostic_event(
        &event("renderer-process-gone", Some(json!({ "reason": "crashed", "exitCode": 1 }))),
        None,
    );
    service.settle();

    assert!(d.crashes().is_empty());
    assert!(!d.has_pending());
}

/// ts: a stale pending file the parser rejects is removed and sends nothing
#[test]
fn a_stale_pending_file_the_parser_rejects_is_removed_and_sends_nothing() {
    let d = Device::new(TempRoot::new(), allowed());
    std::fs::write(
        d.pending_file(),
        aiden_json::to_string(
            &json!({ "version": 1, "id": "x", "exception": { "errors": [{ "value": "/Users/jane" }] } }),
        ),
    )
    .unwrap();
    let service = d.launch(Overrides::default());
    service.start();
    assert!(!d.has_pending());
    assert!(d.crashes().is_empty());
}
