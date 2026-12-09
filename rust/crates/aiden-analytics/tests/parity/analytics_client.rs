//! port-of: main/services/analytics/analytics-client.test.ts
//!
//! The PostHog transport engine over loopback fakes: batching, the outgoing guard, retries,
//! rejection, revocation, the immediate crash send, the separate opt-out request, and the service
//! quit that races a held opt-out. Nothing here reaches the network: every poster is a fake or a
//! loopback server, and the fixed host is asserted before any fake forwards a request.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_analytics::service::{AnalyticsStateStore, IntervalScheduler, ServiceOptions, StoreError, TransportFactory};
use aiden_analytics::transport::{POSTHOG_HOST, PostError, PostHogPoster, PostHogTransport, PostSignal, UreqPoster};
use aiden_analytics::{AnalyticsService, AnalyticsState, ServiceTransport, SuperProperties};
use aiden_core::{EnvSnapshot, FakeClock};
use aiden_json::Value;
use aiden_testkit::TempRoot;

const INSTALL_ID: &str = "0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b";

/// Wait `duration` without `thread::sleep` (the workspace's clock seam).
fn pause(duration: Duration) {
    let (_keep, idle) = std::sync::mpsc::channel::<()>();
    let _ignored = idle.recv_timeout(duration);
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

fn super_props() -> Vec<(&'static str, Value)> {
    vec![
        ("app_version", Value::from("1.40.0")),
        ("platform", Value::from("darwin")),
        ("arch", Value::from("arm64")),
        ("os_major", Value::from(26.0)),
        ("surface", Value::from("desktop")),
        ("channel", Value::from("release")),
    ]
}

fn props(extra: &[(&str, Value)]) -> aiden_json::Object {
    let mut object = aiden_json::Object::new();
    for (key, value) in extra {
        object.insert(*key, value.clone());
    }
    for (key, value) in super_props() {
        object.insert(key, value);
    }
    object
}

fn message(event: &str, extra: &[(&str, Value)]) -> aiden_analytics::AnalyticsMessage {
    aiden_analytics::AnalyticsMessage {
        distinct_id: INSTALL_ID.into(),
        event: event.into(),
        properties: props(extra),
        uuid: None,
        timestamp: None,
    }
}

/// One recorded `/batch/` request, decoded.
#[derive(Debug, Clone, PartialEq)]
struct Recorded {
    url: String,
    events: Vec<Value>,
}

#[derive(Default)]
struct Recorder {
    requests: Mutex<Vec<Recorded>>,
    dispatched: Mutex<u32>,
    status: Mutex<Option<u16>>,
    network_error: Mutex<bool>,
    /// When closed, the next request parks before returning.
    gate: Mutex<Option<Arc<Gate>>>,
    /// Counts responses that completed (the TS test's `optOutResponses`).
    completed: Mutex<u32>,
}

impl Recorder {
    fn ok() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn with_status(status: u16) -> Arc<Self> {
        let recorder = Self::default();
        *recorder.status.lock().unwrap() = Some(status);
        Arc::new(recorder)
    }

    fn offline() -> Arc<Self> {
        let recorder = Self::default();
        *recorder.network_error.lock().unwrap() = true;
        Arc::new(recorder)
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }

    fn dispatched(&self) -> u32 {
        *self.dispatched.lock().unwrap()
    }

    fn completed(&self) -> u32 {
        *self.completed.lock().unwrap()
    }

    fn gate_next(&self) -> Arc<Gate> {
        let gate = Gate::close();
        *self.gate.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    fn events(&self) -> Vec<Value> {
        self.requests().into_iter().flat_map(|request| request.events).collect()
    }

    fn pairs(&self) -> Vec<(String, String)> {
        self.events()
            .into_iter()
            .filter_map(|event| {
                let name = event.get("event").and_then(Value::as_str)?;
                let id = event.get("distinct_id").and_then(Value::as_str)?;
                Some((name.to_owned(), id.to_owned()))
            })
            .collect()
    }
}

impl PostHogPoster for Recorder {
    fn post(&self, url: &str, body: &str, _signal: &PostSignal) -> Result<(), PostError> {
        *self.dispatched.lock().unwrap() += 1;
        if let Some(gate) = self.gate.lock().unwrap().clone() {
            gate.enter();
            gate.wait();
        }
        let payload = aiden_json::parse(body).expect("the engine posts JSON");
        let events = payload.get("batch").and_then(Value::as_array).cloned().unwrap_or_default();
        self.requests.lock().unwrap().push(Recorded { url: url.to_owned(), events });
        let result = if *self.network_error.lock().unwrap() {
            Err(PostError::Unavailable)
        } else {
            match *self.status.lock().unwrap() {
                Some(status) if (400..500).contains(&status) => Err(PostError::Refused),
                Some(status) if status >= 500 => Err(PostError::Unavailable),
                _ => Ok(()),
            }
        };
        if result.is_ok() {
            *self.completed.lock().unwrap() += 1;
        }
        result
    }
}

fn transport(recorder: &Arc<Recorder>) -> PostHogTransport {
    PostHogTransport::with_poster(
        "phc_test",
        Arc::clone(recorder) as Arc<dyn PostHogPoster>,
        Duration::from_millis(1),
        Box::new(|_error| {}),
    )
}

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
    entered: Mutex<bool>,
    entered_changed: Condvar,
}

impl Gate {
    fn close() -> Arc<Self> {
        Arc::new(Self::default())
    }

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

    fn enter(&self) {
        *self.entered.lock().unwrap() = true;
        self.entered_changed.notify_all();
    }

    fn wait_entered(&self) {
        let mut entered = self.entered.lock().unwrap();
        while !*entered {
            entered = self.entered_changed.wait(entered).unwrap();
        }
    }
}

/// ts: an immediate crash send reports success, keeps its id and time, and never reports a failure as sent
#[test]
fn an_immediate_crash_send_reports_success_keeps_its_id_and_time_and_never_reports_a_failure_as_sent() {
    let id = "6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    let mut crash = message("app_crashed", &[("kind", Value::from("unclean_exit"))]);
    crash.uuid = Some(id.into());
    crash.timestamp = Some("2026-10-30T12:00:00.000Z".into());

    let healthy = Recorder::ok();
    let sending = transport(&healthy);
    assert!(sending.capture_now(crash.clone()));
    let recorded = healthy.requests();
    assert_eq!(recorded[0].events[0].get("uuid").and_then(Value::as_str), Some(id));
    assert_eq!(recorded[0].events[0].get("timestamp").and_then(Value::as_str), Some("2026-10-30T12:00:00.000Z"));
    sending.shutdown(Duration::from_millis(1_500));

    let rejected = Recorder::with_status(400);
    let refusing = transport(&rejected);
    assert!(!refusing.capture_now(crash.clone()));
    refusing.discard();

    let offline = Recorder::offline();
    let unreachable = transport(&offline);
    assert!(!unreachable.capture_now(crash.clone()));
    unreachable.discard();

    let stopped = Recorder::ok();
    let stopped_transport = transport(&stopped);
    stopped_transport.shutdown(Duration::from_millis(1_500));
    assert!(!stopped_transport.capture_now(crash.clone()));
    assert_eq!(stopped.requests().len(), 0);

    // A revoked client resolves without a request, which must not count as sent.
    let silenced = Recorder::ok();
    let opted_out = transport(&silenced);
    opted_out.revoke_queue();
    assert!(!opted_out.capture_now(crash));
    assert_eq!(silenced.requests().len(), 0);
    opted_out.discard();
}

/// ts: batched events reach the US host with person and undeclared data stripped
#[test]
fn batched_events_reach_the_us_host_with_person_and_undeclared_data_stripped() {
    let recorder = Recorder::ok();
    let sending = transport(&recorder);

    let mut set = aiden_json::Object::new();
    set.insert("email", Value::from("jane@example.com"));
    sending.capture(message(
        "web_search_used",
        &[
            ("search_provider", Value::from("brave")),
            ("query", Value::from("my secret search")),
            ("$set", Value::Object(set)),
        ],
    ));
    sending.capture(message("rogue_event", &[]));
    sending.flush();

    let requests = recorder.requests();
    let events = recorder.events();
    assert!(requests.iter().all(|request| request.url.starts_with(&format!("{POSTHOG_HOST}/"))));
    assert_eq!(
        events.iter().filter_map(|event| event.get("event").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["web_search_used"]
    );
    let event = &events[0];
    assert_eq!(event.get("distinct_id").and_then(Value::as_str), Some(INSTALL_ID));
    let properties = event.get("properties").and_then(Value::as_object).expect("properties");
    assert_eq!(properties.get("search_provider").and_then(Value::as_str), Some("brave"));
    assert_eq!(properties.get("$process_person_profile").and_then(Value::as_bool), Some(false));
    assert!(!properties.contains_key("query"));
    assert!(!properties.contains_key("$set"));
    let uuid = event.get("uuid").and_then(Value::as_str).expect("an id is assigned");
    assert_eq!(uuid.len(), 36);
    assert!(uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));

    sending.shutdown(Duration::from_millis(1_500));
}

/// ts: undeclared dollar-prefixed properties never reach the request
#[test]
fn undeclared_dollar_prefixed_properties_never_reach_the_request() {
    let recorder = Recorder::ok();
    let sending = transport(&recorder);

    sending.capture(message(
        "terminal_opened",
        &[
            ("$email", Value::from("jane.doe@example.com")),
            ("$ip", Value::from("192.0.2.1")),
            ("$secret", Value::from("private content")),
        ],
    ));
    sending.flush();

    let body = format!("{:?}", recorder.requests());
    assert_eq!(recorder.events().len(), 1);
    for leaked in ["jane.doe@example.com", "192.0.2.1", "private content", "$email", "$secret"] {
        assert!(!body.contains(leaked), "leaked {leaked}");
    }
    sending.shutdown(Duration::from_millis(1_500));
}

/// ts: a batch the server rejects is dropped, not retried or thrown
#[test]
fn a_batch_the_server_rejects_is_dropped_not_retried_or_thrown() {
    let recorder = Recorder::with_status(400);
    let errors = Arc::new(Mutex::new(Vec::new()));
    let captured_errors = Arc::clone(&errors);
    let sending = PostHogTransport::with_poster(
        "phc_test",
        Arc::clone(&recorder) as Arc<dyn PostHogPoster>,
        Duration::from_millis(1),
        Box::new(move |error| captured_errors.lock().unwrap().push(error.to_owned())),
    );

    sending.capture(message("terminal_opened", &[]));
    sending.flush();
    sending.flush();

    assert_eq!(recorder.requests().len(), 1);
    assert_eq!(errors.lock().unwrap().len(), 1);
    sending.shutdown(Duration::from_millis(1_500));
}

/// ts: discarding drops queued events without sending them
#[test]
fn discarding_drops_queued_events_without_sending_them() {
    let recorder = Recorder::ok();
    let sending = transport(&recorder);

    sending.capture(message("terminal_opened", &[]));
    sending.discard();
    sending.capture(message("terminal_opened", &[]));
    sending.flush();

    assert_eq!(recorder.requests(), Vec::new());
}

/// ts: discarding during a flush stops its retries from reaching the network
#[test]
fn discarding_during_a_flush_stops_its_retries_from_reaching_the_network() {
    let recorder = Recorder::with_status(500);
    let gate = recorder.gate_next();
    let sending = transport(&recorder);

    sending.capture(message("terminal_opened", &[]));
    let flushing = {
        let sending = sending.clone();
        std::thread::spawn(move || sending.flush())
    };
    gate.wait_entered();
    assert_eq!(recorder.dispatched(), 1);
    sending.discard();
    gate.open();
    flushing.join().unwrap();
    pause(Duration::from_millis(50));

    assert_eq!(recorder.dispatched(), 1);
}

/// ts: an immediate send goes out on its own
#[test]
fn an_immediate_send_goes_out_on_its_own() {
    let recorder = Recorder::ok();
    let sending = transport(&recorder);

    sending.capture_opt_out(message("analytics_disabled", &[]));

    assert_eq!(
        recorder
            .events()
            .iter()
            .map(|event| { event.get("event").and_then(Value::as_str).unwrap_or_default().to_owned() })
            .collect::<Vec<_>>(),
        ["analytics_disabled"]
    );
    sending.discard();
}

/// ts: quitting while the opt-out response is pending never sends the old lifecycle batch
#[test]
fn quitting_while_the_opt_out_response_is_pending_never_sends_the_old_lifecycle_batch() {
    let root = TempRoot::new();
    let run_directory: PathBuf = root.path().join("run");
    std::fs::create_dir_all(&run_directory).unwrap();
    let recorder = Recorder::ok();
    let gate = recorder.gate_next();
    let sending = Arc::new(transport(&recorder));

    let stored = Arc::new(Mutex::new(AnalyticsState {
        notice_shown_at: Some("2026-10-01T00:00:00.000Z".into()),
        ..AnalyticsState::default()
    }));
    let store_state = Arc::clone(&stored);
    let store: Box<dyn AnalyticsStateStore> = Box::new(MemoryStore(store_state));
    let factory_transport = Arc::clone(&sending);
    let create_transport: Option<TransportFactory> =
        Some(Box::new(move || Ok(Arc::clone(&factory_transport) as Arc<dyn ServiceTransport>)));
    let service = AnalyticsService::new(ServiceOptions {
        store,
        env: EnvSnapshot::from_pairs(Vec::<(String, String)>::new()),
        create_transport,
        super_properties: sup(),
        app_roots: Vec::new(),
        run_directory,
        is_builtin_provider: Box::new(|_| false),
        clock: Arc::new(FakeClock::new(1_793_350_800_000)),
        ids: Arc::new(aiden_testkit::ids(0)),
        local_offset_ms: None,
        scheduler: Box::new(Ticks),
        log: None,
        on_sending_changed: None,
        read_state_sync: None,
        uptime_seconds: None,
    });
    service.start();
    let previous_id = stored.lock().unwrap().install_id.clone();
    assert!(previous_id.is_some());

    let off = service.set_enabled_async(false, None);
    gate.wait_entered();
    let quit = service.shutdown_async(None);
    let consent_while_pending = {
        let state = stored.lock().unwrap();
        (state.enabled, state.install_id.clone())
    };
    // Exercise the engine queue while the final request is held.
    sending.flush();
    gate.open();
    drop(off.wait());
    quit.wait();

    assert_eq!(recorder.pairs(), vec![("analytics_disabled".to_owned(), previous_id.unwrap())]);
    assert_eq!(recorder.completed(), 1, "Opt-out was aborted before its response could complete.");
    assert_eq!(consent_while_pending, (false, None));
    service.mark_clean_exit();
}

/// ts: HTTP redirects cannot forward normal batches or the final opt-out POST
#[test]
fn http_redirects_cannot_forward_normal_batches_or_the_final_opt_out_post() {
    let sink = Loopback::sink();
    let mut received = 0usize;
    for code in [307u16, 308u16] {
        let source = Loopback::redirect(code, sink.url("/sink"));
        let source_url = source.url("/");

        let forwarding = Arc::new(ForwardingPoster { source: source_url });
        let sending = PostHogTransport::with_poster(
            "phc_test",
            forwarding as Arc<dyn PostHogPoster>,
            Duration::from_millis(1),
            Box::new(|_| {}),
        );
        let mut plain = message("terminal_opened", &[]);
        plain.uuid = Some("6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".into());
        sending.capture(plain);
        sending.flush();
        let mut opt_out = message("analytics_disabled", &[]);
        opt_out.uuid = Some("6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".into());
        sending.capture_opt_out(opt_out);
        sending.discard();
        received += source.methods();
    }
    assert!(received >= 4, "each redirect source saw its requests");
    assert_eq!(sink.bodies(), 0, "another origin received an analytics body");
}

/// The test's fake `fetch`: asserts the fixed origin, then posts to a loopback server through the
/// same production agent (redirects off, statuses classified by hand).
struct ForwardingPoster {
    source: String,
}

impl PostHogPoster for ForwardingPoster {
    fn post(&self, url: &str, body: &str, signal: &PostSignal) -> Result<(), PostError> {
        assert_eq!(url, format!("{POSTHOG_HOST}/batch/"));
        UreqPoster::new().post(&self.source, body, signal)
    }
}

// --- loopback HTTP helpers -------------------------------------------------

/// A loopback HTTP server for the redirect case (never the real network).
struct Loopback {
    address: String,
    methods: Arc<Mutex<Vec<String>>>,
    bodies: Arc<Mutex<usize>>,
    _server: Arc<ServerGuard>,
}

impl Loopback {
    fn redirect(code: u16, location: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let methods = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&methods);
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                if let Some((method, _body)) = read_request(&mut stream) {
                    recorded.lock().unwrap().push(method);
                }
                let response = format!(
                    "HTTP/1.1 {code} Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ignored = stream.write_all(response.as_bytes());
            }
        });
        Self { address, methods, bodies: Arc::new(Mutex::new(0)), _server: ServerGuard::new(server) }
    }

    fn sink() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let bodies = Arc::new(Mutex::new(0));
        let recorded = Arc::clone(&bodies);
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                if let Some((_method, body)) = read_request(&mut stream) {
                    *recorded.lock().unwrap() += body.len();
                }
                let _ignored = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            }
        });
        Self { address, methods: Arc::new(Mutex::new(Vec::new())), bodies, _server: ServerGuard::new(server) }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.address)
    }

    fn methods(&self) -> usize {
        self.methods.lock().unwrap().len()
    }

    fn bodies(&self) -> usize {
        *self.bodies.lock().unwrap()
    }
}

/// Keeps a loopback server's thread handle. Its listener ends with the test process.
struct ServerGuard {
    _handle: std::thread::JoinHandle<()>,
}

impl ServerGuard {
    fn new(handle: std::thread::JoinHandle<()>) -> Arc<Self> {
        Arc::new(Self { _handle: handle })
    }
}

fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
    let mut data = Vec::new();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..read]);
        if let Some(index) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let head = String::from_utf8_lossy(&data[..header_end]).to_string();
    let method = head.split_whitespace().next()?.to_owned();
    let length = head
        .lines()
        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(str::trim).map(str::to_owned))
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = data[header_end..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Some((method, body))
}

// --- the service harness for the quit case ---------------------------------

struct MemoryStore(Arc<Mutex<AnalyticsState>>);

impl AnalyticsStateStore for MemoryStore {
    fn read(&self) -> Result<AnalyticsState, StoreError> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn update(
        &self,
        mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
        _is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsState, StoreError> {
        let next = mutate(self.0.lock().unwrap().clone());
        *self.0.lock().unwrap() = next.clone();
        Ok(next)
    }
}

struct Ticks;

impl IntervalScheduler for Ticks {
    fn start(&self, _callback: Box<dyn Fn() + Send + Sync>, _interval_ms: u64) {}
    fn stop(&self) {}
}
