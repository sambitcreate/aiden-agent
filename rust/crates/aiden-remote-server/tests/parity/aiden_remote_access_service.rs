//! port-of: main/services/aiden-remote-service.test.ts
//!
//! The desktop Remote Access manager (`AidenRemoteService`): enable and disable, the LAN and
//! loopback companion port pair, Bonjour start and failure, guided setup, pairing windows and
//! the operations ledger. Real listeners bind on this machine (as in TS); Bonjour, Tailscale and
//! the workspace API are fakes, so nothing leaves loopback.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_host::pairing::{PairingState, PairingTransport};
use aiden_remote_host::state::{
    BotsSupported, ConnectionMode, DeviceType, IssueDeviceInput, StateRegistry, create_default_state,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::access::{
    AccessError, BONJOUR_START_FAILED, BONJOUR_STOPPED, BonjourFailure, BonjourInput, BonjourPublisher,
    RemoteAccessOptions, RemoteAccessService, RemoteApi, RouteAssessment, ServedIdentity, SetupReview, TailscalePort,
    TailscaleStatus, Transport, memoize_workspace_api,
};
use aiden_remote_server::loopback_ports::aiden_loopback_ports;
use aiden_remote_server::router::RequestLog;
use aiden_remote_server::server::BindMode;
use aiden_remote_server::sse::SseTiming;
use base64::Engine as _;
use tokio::io::AsyncReadExt as _;

use crate::client::Client;
use crate::support::{CountingRandom, MemStorage, TestDeps, text};

// ---------------------------------------------------------------------------
// Ports (TS `availablePortPairs`, `canBind`, `reservePort`)
// ---------------------------------------------------------------------------

/// Below Linux's ephemeral range; each test process starts at its own offset.
static NEXT_EVEN_PORT: AtomicU32 = AtomicU32::new(0);

fn can_bind(port: u32, host: &str) -> bool {
    std::net::TcpListener::bind(format!("{host}:{port}")).is_ok()
}

fn can_bind_lan(port: u32) -> bool {
    can_bind(port, "127.0.0.1") && (can_bind(port, "[::]") || can_bind(port, "0.0.0.0"))
}

fn can_bind_port_pair(port: u32) -> bool {
    can_bind_lan(port) && can_bind(port + 1, "127.0.0.1")
}

fn available_port_pairs(count: usize) -> Vec<u32> {
    // Seeds the per-process start once; a later call finds it set and keeps it.
    NEXT_EVEN_PORT
        .compare_exchange(0, 21_000 + (std::process::id() % 4_000) * 2, Ordering::SeqCst, Ordering::SeqCst)
        .ok();
    let mut ports = Vec::new();
    for _ in 0..5_000 {
        let port = NEXT_EVEN_PORT.fetch_add(2, Ordering::SeqCst);
        if port >= 31_000 {
            NEXT_EVEN_PORT.store(21_000, Ordering::SeqCst);
            continue;
        }
        if can_bind_port_pair(port) {
            ports.push(port);
            if ports.len() == count {
                return ports;
            }
        }
    }
    panic!("Only {} test port pairs were available.", ports.len());
}

fn available_port_pair() -> u32 {
    available_port_pairs(1)[0]
}

fn reserve_port(port: u32, host: &str) -> std::net::TcpListener {
    std::net::TcpListener::bind(format!("{host}:{port}")).unwrap()
}

async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future).await.expect("operation timed out")
}

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeBonjour {
    starts: AtomicUsize,
    stops: AtomicUsize,
    inputs: Mutex<Vec<BonjourInput>>,
    failure: Mutex<Option<BonjourFailure>>,
    fail_start: bool,
}

impl BonjourPublisher for FakeBonjour {
    fn start(&self, input: BonjourInput, on_unexpected_failure: BonjourFailure) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            self.starts.fetch_add(1, Ordering::SeqCst);
            self.inputs.lock().unwrap().push(input);
            if self.fail_start {
                return Err("dns-sd unavailable".to_owned());
            }
            *self.failure.lock().unwrap() = Some(on_unexpected_failure);
            Ok(())
        })
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.failure.lock().unwrap().take();
    }
}

impl FakeBonjour {
    fn ports(&self) -> Vec<u16> {
        self.inputs.lock().unwrap().iter().map(|input| input.port).collect()
    }

    fn fail(&self, detail: &str) {
        let failure = self.failure.lock().unwrap().clone().expect("Bonjour started");
        failure(detail.to_owned());
    }
}

#[derive(Default)]
struct FakeTailscale {
    connects: AtomicUsize,
    disconnects: AtomicUsize,
    assessment: Option<RouteAssessment>,
}

impl TailscalePort for FakeTailscale {
    fn status(&self) -> BoxFut<'_, Result<TailscaleStatus, String>> {
        Box::pin(async {
            Ok(TailscaleStatus {
                installed: true,
                https_available: Some(true),
                dns_name: Some("aiden.tailnet.ts.net".to_owned()),
                ..TailscaleStatus::default()
            })
        })
    }

    fn assess_route(
        &self,
        _target: String,
        _ownership: Option<aiden_remote_host::state::TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<RouteAssessment, String>>> {
        let assessment = self.assessment.clone()?;
        Some(Box::pin(async move { Ok(assessment) }))
    }

    fn connect(
        &self,
        target: String,
        _ownership: Option<aiden_remote_host::state::TailscaleOwnership>,
    ) -> BoxFut<'_, Result<aiden_remote_host::state::TailscaleOwnership, String>> {
        Box::pin(async move {
            self.connects.fetch_add(1, Ordering::SeqCst);
            Ok(aiden_remote_host::state::TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target })
        })
    }

    fn disconnect(
        &self,
        _target: String,
        _ownership: aiden_remote_host::state::TailscaleOwnership,
    ) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async {
            self.disconnects.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// The service fixture
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FixtureOptions {
    mode: Option<ConnectionMode>,
    lan_port: Option<u32>,
    enabled: bool,
    port_candidates: Option<Vec<u32>>,
    fail_bonjour_start: bool,
    assessment: Option<&'static str>,
    after_listener_bound: Option<aiden_remote_server::access::AfterListenerBound>,
    workspace_api: Option<aiden_remote_server::access::WorkspaceApiBuilder>,
}

struct Fixture {
    service: RemoteAccessService,
    state: Arc<StateRegistry>,
    storage: Arc<MemStorage>,
    bonjour: Arc<FakeBonjour>,
    tailscale: Arc<FakeTailscale>,
    identity_loads: Arc<AtomicUsize>,
    ca_pem: Arc<Mutex<String>>,
    _dir: tempfile::TempDir,
}

fn wall_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

impl Fixture {
    async fn new(options: FixtureOptions) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut initial = create_default_state(&mut |size| vec![7; size], Some("Aiden Test"), Some(49_220)).unwrap();
        initial.connection_mode = options.mode.unwrap_or(ConnectionMode::Lan);
        initial.lan_port = options.lan_port.unwrap_or_else(available_port_pair);
        initial.enabled = options.enabled;
        let storage = Arc::new(MemStorage::default());
        *storage.stored.lock().unwrap() = initial.to_value();
        let now = Arc::new(std::sync::atomic::AtomicI64::new(wall_ms()));
        let state = Arc::new(StateRegistry::new(
            storage.clone(),
            Arc::new(TestDeps { now: now.clone(), counter: std::sync::atomic::AtomicU64::new(1) }),
            Arc::new(BotsSupported),
        ));
        let bonjour = Arc::new(FakeBonjour { fail_start: options.fail_bonjour_start, ..FakeBonjour::default() });
        let tailscale = Arc::new(FakeTailscale {
            assessment: options.assessment.map(|state| RouteAssessment { state: state.to_owned(), error_code: None }),
            ..FakeTailscale::default()
        });
        let identity_loads = Arc::new(AtomicUsize::new(0));
        let ca_pem = Arc::new(Mutex::new(String::new()));
        let load_identity = {
            let directory = dir.path().join("identity");
            let loads = identity_loads.clone();
            let ca_pem = ca_pem.clone();
            Arc::new(move || {
                loads.fetch_add(1, Ordering::SeqCst);
                let hostnames = vec!["aiden-test".to_owned(), "aiden-test.local".to_owned()];
                let tls = aiden_remote_tls::load_or_create_tls_identity(&aiden_remote_tls::TlsIdentityOptions::new(
                    &directory,
                    &hostnames,
                    wall_ms(),
                ));
                let ca_pem = ca_pem.clone();
                Box::pin(async move {
                    let tls = tls.map_err(|error| error.to_string())?;
                    let body: String =
                        tls.ca_certificate.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
                    let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())?;
                    ca_pem.lock().unwrap().clone_from(&tls.ca_certificate);
                    Ok(ServedIdentity {
                        server_config: aiden_remote_tls::server_config(&tls).map_err(|e| e.to_string())?,
                        server_spki_sha256: tls.server_spki_sha256.clone(),
                        ca_certificate_der_base64: base64::engine::general_purpose::STANDARD.encode(der),
                    })
                }) as BoxFut<'static, Result<ServedIdentity, String>>
            })
        };
        let pin = format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([9u8; 32]));
        let service = RemoteAccessService::new(RemoteAccessOptions {
            state: state.clone(),
            app_version: "0.30.0".to_owned(),
            hostname: "Aiden-Test".to_owned(),
            platform: Some("mac".to_owned()),
            host_platform: "darwin",
            host_kind: "desktop",
            load_identity,
            resolve_endpoint_pin: Some(Arc::new(move |_host: String, _port: u16| {
                let pin = pin.clone();
                Box::pin(async move { Ok(pin) }) as BoxFut<'static, Result<String, String>>
            })),
            tailscale: tailscale.clone(),
            bonjour: bonjour.clone(),
            workspace_api: options.workspace_api,
            port_candidates: options.port_candidates.map(|candidates| {
                Arc::new(move |_: u32| candidates.clone()) as Arc<dyn Fn(u32) -> Vec<u32> + Send + Sync>
            }),
            after_listener_bound: options.after_listener_bound,
            lan_bind: BindMode::Wildcard,
            now: Arc::new(wall_ms),
            random: Arc::new(CountingRandom::default()),
            log: Arc::new(|_: &RequestLog| {}),
            sse: SseTiming::default(),
        });
        Self { service, state, storage, bonjour, tailscale, identity_loads, ca_pem, _dir: dir }
    }

    async fn mode(mode: ConnectionMode) -> Self {
        Self::new(FixtureOptions { mode: Some(mode), ..FixtureOptions::default() }).await
    }

    /// `persisted()`.
    fn persisted(&self) -> Value {
        self.storage.stored.lock().unwrap().clone()
    }

    fn persisted_port(&self) -> u32 {
        u32::try_from(self.persisted().get("lanPort").and_then(Value::as_i64).unwrap()).unwrap()
    }

    fn persisted_enabled(&self) -> bool {
        self.persisted().get("enabled").and_then(Value::as_bool).unwrap()
    }

    async fn review(&self) -> SetupReview {
        SetupReview::from(&self.state.snapshot().await.unwrap())
    }

    async fn running(&self) -> bool {
        self.service.status().await.unwrap().running
    }

    async fn cleanup(self) {
        self.service.stop_and_settle().await;
    }
}

fn message(error: &AccessError) -> String {
    error.to_string()
}

fn issue_phone(name: &str) -> IssueDeviceInput {
    IssueDeviceInput {
        name: name.to_owned(),
        device_type: Some(DeviceType::Iphone),
        client_version: "1".to_owned(),
        capabilities: None,
        accepts_bot_capabilities: false,
        accepts_progress_capabilities: false,
        authorize_commit: None,
    }
}

// ---------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------

/// ts: a failed loopback companion bind rolls back the partial LAN listener before retrying
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_loopback_companion_bind_rolls_back_the_partial_lan_listener_before_retrying() {
    let ports = available_port_pairs(2);
    let (partial_port, fallback_port) = (ports[0], ports[1]);
    let blocker = reserve_port(partial_port + 1, "127.0.0.1");
    let held: Arc<tokio::sync::Mutex<Option<tokio::net::TcpStream>>> = Arc::default();
    let hook_held = held.clone();
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(partial_port),
        port_candidates: Some(vec![partial_port, fallback_port]),
        after_listener_bound: Some(Arc::new(move |transport, port| {
            let held = hook_held.clone();
            Box::pin(async move {
                if transport != Transport::Lan || u32::from(port) != partial_port {
                    return;
                }
                let socket = tokio::net::TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port))).await.unwrap();
                *held.lock().await = Some(socket);
            })
        })),
        ..FixtureOptions::default()
    })
    .await;
    within(app.service.set_enabled(true)).await.unwrap();
    let mut socket = held.lock().await.take().expect("a connection was held on the partial listener");
    let mut buffer = [0u8; 16];
    let read = within(socket.read(&mut buffer)).await;
    assert!(matches!(read, Ok(0) | Err(_)), "the held connection was destroyed");
    assert_eq!(app.persisted_port(), fallback_port);
    assert!(can_bind_lan(partial_port), "the first candidate LAN listener was released");
    assert_eq!(app.bonjour.ports(), [u16::try_from(fallback_port).unwrap()]);
    app.cleanup().await;
    drop(blocker);
}

/// ts: explicitly disabling Remote Access clears stale port remediation
#[tokio::test(flavor = "multi_thread")]
async fn explicitly_disabling_remote_access_clears_stale_port_remediation() {
    let ports = available_port_pairs(2);
    let (paired_port, alternate_port) = (ports[0], ports[1]);
    let blocker = reserve_port(paired_port, "[::]");
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(paired_port),
        port_candidates: Some(vec![paired_port, alternate_port]),
        ..FixtureOptions::default()
    })
    .await;
    app.state.issue_device(issue_phone("Previous iPhone")).await.unwrap();
    let refused = app.service.set_enabled(true).await.unwrap_err();
    assert!(matches!(refused, AccessError::PortInUse { .. }), "{refused}");
    app.service.set_enabled(false).await.unwrap();

    let status = app.service.status().await.unwrap();
    assert_eq!(status.error_code, None);
    let moved = app.service.move_to_available_port().await.unwrap_err();
    assert!(message(&moved).contains("does not currently need a different port"), "{moved}");
    assert!(!app.persisted_enabled());
    assert_eq!(app.persisted_port(), paired_port);
    assert!(can_bind_lan(alternate_port));
    app.cleanup().await;
    drop(blocker);
}

/// ts: Bonjour launch rejection rolls back listeners and never reports a running service
#[tokio::test(flavor = "multi_thread")]
async fn bonjour_launch_rejection_rolls_back_listeners_and_never_reports_a_running_service() {
    let port = available_port_pair();
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(port),
        port_candidates: Some(vec![port]),
        fail_bonjour_start: true,
        ..FixtureOptions::default()
    })
    .await;
    let error = app.service.set_enabled(true).await.unwrap_err();
    assert!(message(&error).contains("dns-sd unavailable"), "{error}");
    let status = app.service.status().await.unwrap();
    assert!(!status.running);
    assert_eq!(status.error.as_deref(), Some(BONJOUR_START_FAILED));
    assert!(!status.error.unwrap().contains("dns-sd unavailable"));
    assert!(can_bind_lan(port));
    assert!(can_bind(port + 1, "127.0.0.1"));
    assert!(!app.persisted_enabled());
    app.cleanup().await;
}

/// ts: unexpected Bonjour termination stops the transport and exposes safe recovery
#[tokio::test(flavor = "multi_thread")]
async fn unexpected_bonjour_termination_stops_the_transport_and_exposes_safe_recovery() {
    let app = Fixture::mode(ConnectionMode::Both).await;
    app.service.set_enabled(true).await.unwrap();
    app.bonjour.fail("private dns-sd detail");
    let status = app.service.status().await.unwrap();
    assert!(!status.running);
    assert_eq!(status.error.as_deref(), Some(BONJOUR_STOPPED));
    assert!(!status.error.unwrap().contains("private dns-sd detail"));
    app.cleanup().await;
}

/// ts: a failed workspace API build is retried by the next enable instead of wedging Remote Access
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_workspace_api_build_is_retried_by_the_next_enable_instead_of_wedging_remote_access() {
    let builds: Arc<Mutex<Vec<String>>> = Arc::default();
    let fail_next = Arc::new(AtomicBool::new(true));
    let build = {
        let builds = builds.clone();
        let fail_next = fail_next.clone();
        Arc::new(move |instance_id: String| {
            builds.lock().unwrap().push(instance_id);
            let fail = fail_next.swap(false, Ordering::SeqCst);
            Box::pin(async move {
                if fail {
                    return Err("operations journal unavailable".to_owned());
                }
                Ok(RemoteApi::default())
            }) as BoxFut<'static, Result<RemoteApi, String>>
        })
    };
    let app =
        Fixture::new(FixtureOptions { workspace_api: Some(memoize_workspace_api(build)), ..FixtureOptions::default() })
            .await;
    app.service.initialize().await.unwrap();
    let error = app.service.set_enabled(true).await.unwrap_err();
    assert!(message(&error).contains("operations journal unavailable"), "{error}");
    assert!(!app.running().await);

    app.service.set_enabled(true).await.unwrap();
    assert!(app.running().await);
    assert_eq!(builds.lock().unwrap().len(), 2);

    // A successful build is shared by later starts of the same instance.
    app.service.set_enabled(false).await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    assert!(app.running().await);
    let builds = builds.lock().unwrap().clone();
    assert_eq!(builds.len(), 2);
    assert_eq!(builds.iter().collect::<std::collections::HashSet<_>>().len(), 1);
    app.cleanup().await;
}

/// ts: disabled startup creates no identity, listener, or Bonjour advertisement
#[tokio::test(flavor = "multi_thread")]
async fn disabled_startup_creates_no_identity_listener_or_bonjour_advertisement() {
    let app = Fixture::mode(ConnectionMode::Lan).await;
    app.service.initialize().await.unwrap();
    assert_eq!(
        app.service.status().await.unwrap().to_value(),
        json!({
            "enabled": false,
            "running": false,
            "connectionMode": "lan",
            "lanPort": i64::from(app.persisted_port()),
            "tailscaleConnected": false,
            "tailscaleInstalled": false,
            "tailscaleRouteState": "unavailable",
            "pairedDeviceCount": 0,
            "approvedRootCount": 0,
        })
    );
    assert_eq!(app.identity_loads.load(Ordering::SeqCst), 0);
    assert_eq!(app.bonjour.starts.load(Ordering::SeqCst), 0);
    app.cleanup().await;
}

/// ts: renaming the Mac updates authenticated projection and Bonjour without rotating identity
#[tokio::test(flavor = "multi_thread")]
async fn renaming_the_mac_updates_authenticated_projection_and_bonjour_without_rotating_identity() {
    let app = Fixture::mode(ConnectionMode::Lan).await;
    app.service.set_enabled(true).await.unwrap();
    let opened = app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    let port = u16::try_from(app.persisted_port()).unwrap();
    let ca_pem = app.ca_pem.lock().unwrap().clone();
    let client = Client::new(&ca_pem, SocketAddr::from(([127, 0, 0, 1], port)));
    let body = aiden_json::to_string(&json!({
        "secret": text(&opened.pairing.bootstrap, "secret").as_str(),
        "deviceName": "Phone",
        "deviceType": "iphone",
        "clientVersion": "1",
    }));
    let paired = client
        .send("POST", "/api/aiden/v1/pairing/exchange", &[("content-type", "application/json")], Some(body.as_bytes()))
        .await;
    assert_eq!(paired.status, 200, "{}", String::from_utf8_lossy(&paired.body));
    let paired = paired.json();
    let identity = text(&app.persisted(), "instanceId");
    let device_id = text(&paired, "deviceId");
    app.service.set_display_name("Studio Mac").await.unwrap();
    let authorization = format!("Bearer {}", text(&paired, "credential"));
    let projection = client
        .send(
            "GET",
            "/api/aiden/v1/server",
            &[("authorization", authorization.as_str()), ("aiden-protocol-version", "1")],
            None,
        )
        .await;
    assert_eq!(projection.status, 200);
    let projection = projection.json();
    assert_eq!(text(&projection, "instanceId"), identity);
    assert_eq!(text(&projection, "name"), "Studio Mac");
    assert_eq!(text(&app.persisted(), "instanceId"), identity);
    assert_eq!(app.state.list_devices().await.unwrap()[0].id, device_id);
    assert_eq!(app.bonjour.inputs.lock().unwrap().last().unwrap().display_name, "Studio Mac");
    app.cleanup().await;
}

/// ts: guided LAN setup enables access and issues one expiring pairing in one operation
#[tokio::test(flavor = "multi_thread")]
async fn guided_lan_setup_enables_access_and_issues_one_expiring_pairing_in_one_operation() {
    let f = Fixture::mode(ConnectionMode::Lan).await;
    let before = f.review().await;
    let pairing = f.service.setup_pairing(PairingTransport::Lan, &before, None).await.unwrap();
    assert!(!pairing.qr_payload.is_empty());
    assert!(!pairing.pairing.manual_code.is_empty());
    assert!(f.state.snapshot().await.unwrap().enabled);
    assert!(f.running().await);
    assert_eq!(f.tailscale.connects.load(Ordering::SeqCst), 0);
    assert_eq!(f.service.pairing_status().map(|status| status.state), Some(PairingState::AwaitingScan));
    let again = f.service.setup_pairing(PairingTransport::Lan, &f.review().await, None).await.unwrap_err();
    assert!(message(&again).contains("already open"), "{again}");
    assert_eq!(f.service.pairing_status().map(|status| status.session_id), Some(pairing.pairing.session_id));
    f.cleanup().await;
}

/// ts: guided setup rejects a stale review before enabling listeners
#[tokio::test(flavor = "multi_thread")]
async fn guided_setup_rejects_a_stale_review_before_enabling_listeners() {
    let f = Fixture::mode(ConnectionMode::Lan).await;
    let before = f.review().await;
    f.service.set_connection_mode(ConnectionMode::Both).await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Lan, &before, None).await.unwrap_err();
    assert!(message(&error).contains("changed"), "{error}");
    assert!(!f.state.snapshot().await.unwrap().enabled);
    assert_eq!(f.bonjour.starts.load(Ordering::SeqCst), 0);
    f.cleanup().await;
}

/// ts: guided setup rolls back newly enabled listeners if its owning window closes
#[tokio::test(flavor = "multi_thread")]
async fn guided_setup_rolls_back_newly_enabled_listeners_if_its_owning_window_closes() {
    let current = Arc::new(AtomicBool::new(true));
    let closed = current.clone();
    let f = Fixture::new(FixtureOptions {
        after_listener_bound: Some(Arc::new(move |_, _| {
            closed.store(false, Ordering::SeqCst);
            Box::pin(async {})
        })),
        ..FixtureOptions::default()
    })
    .await;
    let owner = current.clone();
    let error = f
        .service
        .setup_pairing(PairingTransport::Lan, &f.review().await, Some(Arc::new(move || owner.load(Ordering::SeqCst))))
        .await
        .unwrap_err();
    assert!(message(&error).contains("cancelled"), "{error}");
    assert!(!f.state.snapshot().await.unwrap().enabled);
    assert!(!f.running().await);
    assert!(f.service.pairing_status().is_none());
    f.cleanup().await;
}

/// ts: simultaneous guided setup cannot issue competing pairing sessions
#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_guided_setup_cannot_issue_competing_pairing_sessions() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (hook_reached, hook_gate) = (reached.clone(), gate.clone());
    let f = Fixture::new(FixtureOptions {
        after_listener_bound: Some(Arc::new(move |_, _| {
            let (reached, gate) = (hook_reached.clone(), hook_gate.clone());
            Box::pin(async move {
                reached.notify_one();
                drop(gate.acquire().await.unwrap());
            })
        })),
        ..FixtureOptions::default()
    })
    .await;
    let before = f.review().await;
    let first = {
        let service = f.service.clone();
        let before = before.clone();
        tokio::spawn(async move { service.setup_pairing(PairingTransport::Lan, &before, None).await })
    };
    within(reached.notified()).await;
    let competing = f.service.setup_pairing(PairingTransport::Lan, &before, None).await.unwrap_err();
    assert!(message(&competing).contains("already in progress"), "{competing}");
    gate.add_permits(16);
    let first = within(first).await.unwrap().unwrap();
    assert!(!first.qr_payload.is_empty());
    f.cleanup().await;
}

/// ts: failed guided setup preserves an already enabled local connection
#[tokio::test(flavor = "multi_thread")]
async fn failed_guided_setup_preserves_an_already_enabled_local_connection() {
    let f = Fixture::new(FixtureOptions { assessment: Some("unrelated_conflict"), ..FixtureOptions::default() }).await;
    f.service.set_enabled(true).await.unwrap();
    let before = f.review().await;
    assert!(f.service.setup_pairing(PairingTransport::Tailscale, &before, None).await.is_err());
    let after = f.state.snapshot().await.unwrap();
    assert!(after.enabled);
    assert_eq!(after.connection_mode, ConnectionMode::Lan);
    assert!(f.running().await);
    assert_eq!(after.tailscale_ownership, None);
    f.cleanup().await;
}

/// ts: a removed device is kept for Settings but neither counts as paired nor pins the connection method
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_device_is_kept_for_settings_but_neither_counts_as_paired_nor_pins_the_connection_method() {
    let f = Fixture::new(FixtureOptions { assessment: Some("owned"), ..FixtureOptions::default() }).await;
    f.service.set_enabled(true).await.unwrap();
    let issued = f.state.issue_device(issue_phone("Old phone")).await.unwrap();
    assert_eq!(f.service.status().await.unwrap().paired_device_count, 1);
    // A live phone could be stranded by a method change, so guided setup refuses one.
    let refused = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap_err();
    assert!(message(&refused).contains("saved connection"), "{refused}");
    assert!(f.state.revoke_device(&issued.device.id).await.unwrap());
    assert_eq!(f.service.status().await.unwrap().paired_device_count, 0);
    let listed = f.state.list_devices().await.unwrap();
    assert_eq!(listed.len(), 1, "the removed phone stays listed");
    assert!(listed[0].revoked_at.is_some());
    // Nothing is left to strand, so the person may now switch to Tailscale.
    let pairing = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap();
    assert!(!pairing.qr_payload.is_empty());
    assert_eq!(f.state.snapshot().await.unwrap().connection_mode, ConnectionMode::Tailscale);
    f.cleanup().await;
}

/// ts: guided setup never changes the mode of a saved private connection
#[tokio::test(flavor = "multi_thread")]
async fn guided_setup_never_changes_the_mode_of_a_saved_private_connection() {
    let f = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Tailscale),
        assessment: Some("owned"),
        ..FixtureOptions::default()
    })
    .await;
    f.service.set_enabled(true).await.unwrap();
    f.service.connect_tailscale().await.unwrap();
    let before = f.state.snapshot().await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Lan, &SetupReview::from(&before), None).await.unwrap_err();
    assert!(message(&error).contains("saved connection"), "{error}");
    assert_eq!(f.state.snapshot().await.unwrap(), before);
    assert_eq!(f.tailscale.disconnects.load(Ordering::SeqCst), 0);
    f.cleanup().await;
}

/// ts: a Remote enable that failed on a torn operations ledger succeeds once the file is repaired
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_enable_that_failed_on_a_torn_operations_ledger_succeeds_once_the_file_is_repaired() {
    use aiden_remote_host::operations::contract::{IdempotencyLedger, LedgerOptions};
    use aiden_remote_host::operations::store::{OPERATIONS_FILE, open_operation_ledger};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(OPERATIONS_FILE);
    std::fs::write(&file, r#"{"version":1,"entries":["#).unwrap();
    let options = LedgerOptions::new(Arc::new(wall_ms), Arc::new(|| "op_test".to_owned()));

    assert!(open_operation_ledger(dir.path(), options.clone()).is_err(), "a torn ledger is never overwritten");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        r#"{"version":1,"entries":["#,
        "the torn file is kept for repair"
    );

    // The owner repairs the file; the next enable in the same process reads it again.
    let repaired = IdempotencyLedger::new(None, options.clone()).unwrap().snapshot().unwrap();
    std::fs::write(&file, aiden_json::to_string(&repaired)).unwrap();
    let (_store, ledger) = open_operation_ledger(dir.path(), options).unwrap();
    assert_eq!(ledger.snapshot().unwrap().get("entries"), repaired.get("entries"));
    let written = aiden_json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written.get("version").and_then(Value::as_i64), Some(1), "the repaired ledger is written back");
}

/// ts: both Remote listeners register their ports as Aiden's own while they listen
#[tokio::test(flavor = "multi_thread")]
async fn both_remote_listeners_register_their_ports_as_aidens_own_while_they_listen() {
    let app = Fixture::mode(ConnectionMode::Both).await;
    app.service.set_enabled(true).await.unwrap();
    let lan_port = u16::try_from(app.persisted_port()).unwrap();
    assert!(aiden_loopback_ports().has(lan_port), "the LAN listener binds beyond loopback and still registers");
    assert!(aiden_loopback_ports().has(lan_port + 1), "the loopback companion registers");
    app.service.stop_and_settle().await;
    assert!(!aiden_loopback_ports().has(lan_port));
    assert!(!aiden_loopback_ports().has(lan_port + 1));
    app.cleanup().await;
}

/// ts: beginPairing distinguishes disabled Remote Access from an enabled service whose listeners are stopped
#[tokio::test(flavor = "multi_thread")]
async fn begin_pairing_distinguishes_disabled_remote_access_from_an_enabled_service_whose_listeners_are_stopped() {
    let disabled = Fixture::mode(ConnectionMode::Lan).await;
    let error = disabled.service.begin_pairing(PairingTransport::Lan).await.unwrap_err();
    assert!(message(&error).contains("Enable Aiden Remote before pairing a device."), "{error}");
    disabled.cleanup().await;

    let stopped =
        Fixture::new(FixtureOptions { mode: Some(ConnectionMode::Both), enabled: true, ..FixtureOptions::default() })
            .await;
    // Listeners were never started (initialize() was not run).
    let error = stopped.service.begin_pairing(PairingTransport::Tailscale).await.unwrap_err();
    assert!(message(&error).contains("Aiden Remote is enabled, but its local service is not running."), "{error}");
    stopped.cleanup().await;
}
