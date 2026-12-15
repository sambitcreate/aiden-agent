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
    BotsSupported, ConnectionMode, DeviceType, IssueDeviceInput, StateDocument, StateRegistry, create_default_state,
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
    reconciles: AtomicUsize,
    status_calls: AtomicUsize,
    assessment_calls: AtomicUsize,
    inspection_calls: AtomicUsize,
    targets: Mutex<Vec<String>>,
    disconnect_targets: Mutex<Vec<String>>,
    connect_error: Mutex<Option<String>>,
    config: Mutex<Option<FakeTailscaleConfig>>,
}

/// What the tailscale fake was configured with (it cannot be `Default`).
struct FakeTailscaleConfig {
    assessment: Option<RouteAssessment>,
    inspection: Option<aiden_remote_server::access::RouteInspection>,
    serve_status: Option<aiden_remote_server::tailscale::route::TailscaleStatus>,
    https: Option<bool>,
    takeover: bool,
    fail_disconnect: bool,
    status_failure_at_call: Option<usize>,
    reconcile: Option<Reconcile>,
}

/// `reconcilePendingOutcome()` over the shared state registry.
type Reconcile = Arc<dyn Fn() -> BoxFut<'static, Result<&'static str, String>> + Send + Sync>;

impl FakeTailscale {
    fn configured(&self) -> std::sync::MutexGuard<'_, Option<FakeTailscaleConfig>> {
        self.config.lock().unwrap()
    }

    fn fail_connects(&self, message: &str) {
        *self.connect_error.lock().unwrap() = Some(message.to_owned());
    }

    fn succeed_connects(&self) {
        *self.connect_error.lock().unwrap() = None;
    }

    fn set_assessment(&self, state: &str, error_code: Option<&str>) {
        if let Some(config) = self.configured().as_mut() {
            config.assessment =
                Some(RouteAssessment { state: state.to_owned(), error_code: error_code.map(str::to_owned) });
        }
    }
}

impl TailscalePort for FakeTailscale {
    fn status(&self) -> BoxFut<'_, Result<TailscaleStatus, String>> {
        let call = self.status_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let guard = self.configured();
        let Some(config) = guard.as_ref() else {
            return Box::pin(async { Err("tailscale status unavailable".to_owned()) });
        };
        if config.status_failure_at_call == Some(call) {
            return Box::pin(async { Err("tailscale status unavailable".to_owned()) });
        }
        let serve = config.serve_status.clone();
        let https = config.https.unwrap_or(true);
        let targets = serve
            .as_ref()
            .map(aiden_remote_server::tailscale::route::aiden_tailscale_canonical_loopback_targets)
            .unwrap_or_default();
        Box::pin(async move {
            Ok(TailscaleStatus {
                installed: true,
                https_available: Some(https),
                dns_name: Some("aiden.tailnet.ts.net".to_owned()),
                serve_status: serve,
                serve_targets: targets,
                ..TailscaleStatus::default()
            })
        })
    }

    fn inspect_route(
        &self,
        _target: String,
        _ownership: Option<aiden_remote_host::state::TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<aiden_remote_server::access::RouteInspection, String>>> {
        let inspection = self.configured().as_ref()?.inspection.clone()?;
        self.inspection_calls.fetch_add(1, Ordering::SeqCst);
        Some(Box::pin(async move { Ok(inspection) }))
    }

    fn assess_route(
        &self,
        _target: String,
        _ownership: Option<aiden_remote_host::state::TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<RouteAssessment, String>>> {
        let assessment = self.configured().as_ref()?.assessment.clone()?;
        self.assessment_calls.fetch_add(1, Ordering::SeqCst);
        Some(Box::pin(async move { Ok(assessment) }))
    }

    fn connect(
        &self,
        target: String,
        _ownership: Option<aiden_remote_host::state::TailscaleOwnership>,
    ) -> BoxFut<'_, Result<aiden_remote_host::state::TailscaleOwnership, String>> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        self.targets.lock().unwrap().push(target.clone());
        Box::pin(async move {
            if let Some(message) = self.connect_error.lock().unwrap().clone() {
                return Err(message);
            }
            Ok(aiden_remote_host::state::TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target })
        })
    }

    fn disconnect(
        &self,
        target: String,
        _ownership: aiden_remote_host::state::TailscaleOwnership,
    ) -> BoxFut<'_, Result<(), String>> {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
        self.disconnect_targets.lock().unwrap().push(target);
        let fail = self.configured().as_ref().is_some_and(|config| config.fail_disconnect);
        Box::pin(async move {
            if fail {
                return Err("tailscale route unavailable".to_owned());
            }
            Ok(())
        })
    }

    fn review_takeover(
        &self,
        _target: String,
        _ownership: Option<aiden_remote_host::state::TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<aiden_remote_server::access::TailscaleTakeoverReview, String>>> {
        self.configured().as_ref()?.takeover.then_some(())?;
        Some(Box::pin(async {
            Ok(aiden_remote_server::access::TailscaleTakeoverReview {
                token: "A".repeat(32),
                expires_at: wall_ms() + 30_000,
            })
        }))
    }

    fn take_over(
        &self,
        target: String,
        token: String,
        persist: aiden_remote_server::access::PersistOwnership,
    ) -> Option<BoxFut<'_, Result<aiden_remote_host::state::TailscaleOwnership, String>>> {
        self.configured().as_ref()?.takeover.then_some(())?;
        Some(Box::pin(async move {
            assert_eq!(token, "A".repeat(32));
            let ownership = aiden_remote_host::state::TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target };
            persist(ownership.clone()).await?;
            Ok(ownership)
        }))
    }

    fn reconcile_pending_outcome(&self) -> Option<BoxFut<'_, Result<&'static str, String>>> {
        let reconcile = self.configured().as_ref()?.reconcile.clone()?;
        self.reconciles.fetch_add(1, Ordering::SeqCst);
        Some(reconcile())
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
    assessment_error: Option<&'static str>,
    inspection: Option<aiden_remote_server::access::RouteInspection>,
    serve_status: Option<aiden_remote_server::tailscale::route::TailscaleStatus>,
    https: Option<bool>,
    takeover: bool,
    fail_tailscale_disconnect: bool,
    status_failure_at_call: Option<usize>,
    connect_fails_with: Option<&'static str>,
    initial: Option<Arc<dyn Fn(&mut StateDocument) + Send + Sync>>,
    pin_error: Option<&'static str>,
    pairing_requests: Option<bool>,
    after_listener_bound: Option<aiden_remote_server::access::AfterListenerBound>,
    workspace_api: Option<aiden_remote_server::access::WorkspaceApiBuilder>,
    /// TS fixture `revokeDevice`: what else a connection-request revocation closes, run before
    /// and after the registry revocation (as `revokeAidenRemoteRuntimeDevice`'s callers do).
    revoke_hook: Option<RevokeHook>,
}

/// What a test's connection-request revocation also closes.
type RevokeHook = Arc<dyn Fn(&str) + Send + Sync>;

struct Fixture {
    service: RemoteAccessService,
    state: Arc<StateRegistry>,
    storage: Arc<MemStorage>,
    bonjour: Arc<FakeBonjour>,
    tailscale: Arc<FakeTailscale>,
    identity_loads: Arc<AtomicUsize>,
    ca_pem: Arc<Mutex<String>>,
    directory: std::path::PathBuf,
    pin_calls: Arc<AtomicUsize>,
    accepted_pairing_requests: Arc<Mutex<bool>>,
    pairing_request_notifications: Arc<AtomicUsize>,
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
        if let Some(configure) = &options.initial {
            configure(&mut initial);
        }
        let storage = Arc::new(MemStorage::default());
        *storage.stored.lock().unwrap() = initial.to_value();
        let now = Arc::new(std::sync::atomic::AtomicI64::new(wall_ms()));
        let state = Arc::new(StateRegistry::new(
            storage.clone(),
            Arc::new(TestDeps { now: now.clone(), counter: std::sync::atomic::AtomicU64::new(1) }),
            Arc::new(BotsSupported),
        ));
        let bonjour = Arc::new(FakeBonjour { fail_start: options.fail_bonjour_start, ..FakeBonjour::default() });
        let reconcile_state = Arc::clone(&state);
        let tailscale = Arc::new(FakeTailscale {
            config: Mutex::new(Some(FakeTailscaleConfig {
                assessment: options.assessment.map(|state| RouteAssessment {
                    state: state.to_owned(),
                    error_code: options.assessment_error.map(str::to_owned),
                }),
                inspection: options.inspection,
                serve_status: options.serve_status,
                https: options.https,
                takeover: options.takeover,
                fail_disconnect: options.fail_tailscale_disconnect,
                status_failure_at_call: options.status_failure_at_call,
                reconcile: Some(Arc::new(move || {
                    let state = Arc::clone(&reconcile_state);
                    Box::pin(async move {
                        let pending =
                            state.snapshot().await.map_err(|error| error.to_string())?.tailscale_pending_outcome;
                        let Some(pending) = pending else {
                            return Err("tailscale_reconciliation_unavailable".to_owned());
                        };
                        let target = pending.get("target").and_then(Value::as_str).unwrap_or_default().to_owned();
                        let ownership = (pending.get("operation").and_then(Value::as_str) != Some("disconnect"))
                            .then_some(aiden_remote_host::state::TailscaleOwnership {
                                path: "/api/aiden/v1".to_owned(),
                                target,
                            });
                        let operation = if ownership.is_some() { "connected" } else { "disconnected" };
                        state.commit_tailscale_outcome(ownership).await.map_err(|error| error.to_string())?;
                        Ok(operation)
                    })
                })),
            })),
            ..FakeTailscale::default()
        });
        if let Some(message) = options.connect_fails_with {
            tailscale.fail_connects(message);
        }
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
        let pin_calls = Arc::new(AtomicUsize::new(0));
        let pin_calls_hook = Arc::clone(&pin_calls);
        let pin_error = options.pin_error;
        let service = RemoteAccessService::new(RemoteAccessOptions {
            state: state.clone(),
            app_version: "0.30.0".to_owned(),
            hostname: "Aiden-Test".to_owned(),
            platform: Some("mac".to_owned()),
            host_platform: "darwin",
            host_kind: "desktop",
            load_identity,
            resolve_endpoint_pin: Some(Arc::new(move |_host: String, _port: u16| {
                pin_calls_hook.fetch_add(1, Ordering::SeqCst);
                let pin = pin.clone();
                Box::pin(async move {
                    if let Some(message) = pin_error {
                        return Err(message.to_owned());
                    }
                    Ok(pin)
                }) as BoxFut<'static, Result<String, String>>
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
        // Desktop connection requests: an in-memory "Accept connection requests" setting and
        // the registry's own revocation, exactly like the TS fixture's pairingRequestSettings.
        let accepted_pairing_requests = Arc::new(Mutex::new(options.pairing_requests.unwrap_or(true)));
        let pairing_request_notifications = Arc::new(AtomicUsize::new(0));
        if options.pairing_requests.is_some() {
            let accept = Arc::clone(&accepted_pairing_requests);
            let load = Arc::clone(&accept);
            let save = Arc::clone(&accept);
            let registry = Arc::clone(&state);
            let notifications = Arc::clone(&pairing_request_notifications);
            service.with_pairing_requests(aiden_remote_server::access::PairingRequestSettingsPort {
                load: Arc::new(move || {
                    let accept = Arc::clone(&load);
                    Box::pin(async move { Ok(*accept.lock().unwrap()) })
                }),
                save: Arc::new(move |value: bool| {
                    let accept = Arc::clone(&save);
                    Box::pin(async move {
                        *accept.lock().unwrap() = value;
                        Ok(())
                    })
                }),
                revoke_device: {
                    let hook = options.revoke_hook.clone();
                    Arc::new(move |device_id: String| {
                        let registry = Arc::clone(&registry);
                        let hook = hook.clone();
                        Box::pin(async move {
                            if let Some(hook) = &hook {
                                hook(&device_id);
                            }
                            let revoked = registry.revoke_device(&device_id).await.map_err(|error| error.to_string());
                            if let Some(hook) = &hook {
                                hook(&device_id);
                            }
                            revoked
                        })
                    })
                },
                notify_changed: Some(Arc::new(move || {
                    notifications.fetch_add(1, Ordering::SeqCst);
                })),
                notify_pairing_changed: None,
            });
        }
        Self {
            service,
            state,
            storage,
            bonjour,
            tailscale,
            identity_loads,
            ca_pem,
            directory: dir.path().to_path_buf(),
            pin_calls,
            accepted_pairing_requests,
            pairing_request_notifications,
            _dir: dir,
        }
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

/// ts: service status consumes one atomic Tailscale route inspection
#[tokio::test(flavor = "multi_thread")]
async fn service_status_consumes_one_atomic_tailscale_route_inspection() {
    let inspection = aiden_remote_server::access::RouteInspection {
        connection_status: TailscaleStatus {
            installed: true,
            dns_name: Some("aiden.tailnet.ts.net".to_owned()),
            https_available: Some(true),
            ..TailscaleStatus::default()
        },
        assessment: RouteAssessment { state: "other_aiden_live".to_owned(), error_code: None },
    };
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        inspection: Some(inspection),
        ..FixtureOptions::default()
    })
    .await;
    within(app.service.set_enabled(true)).await.unwrap();
    app.tailscale.status_calls.store(0, Ordering::SeqCst);
    app.tailscale.assessment_calls.store(0, Ordering::SeqCst);
    app.tailscale.inspection_calls.store(0, Ordering::SeqCst);
    let status = within(app.service.status()).await.unwrap();
    assert_eq!(status.tailscale_route_state, "other_aiden_live");
    assert!(status.tailscale_installed);
    assert_eq!(status.tailscale_endpoint.as_deref(), Some("https://aiden.tailnet.ts.net/api/aiden/v1"));
    assert_eq!(app.tailscale.inspection_calls.load(Ordering::SeqCst), 1);
    assert_eq!(app.tailscale.status_calls.load(Ordering::SeqCst), 0);
    assert_eq!(app.tailscale.assessment_calls.load(Ordering::SeqCst), 0);
    app.cleanup().await;
}

/// `plainHealth(port)`: the health status over plain HTTP; an inactive transport resets the
/// connection instead.
async fn plain_health(port: u32) -> Result<u16, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], u16::try_from(port).unwrap())))
        .await
        .map_err(|error| error.to_string())?;
    stream
        .write_all(b"GET /api/aiden/v1/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .map_err(|error| error.to_string())?;
    let mut buffer = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut buffer))
        .await
        .map_err(|_| "timeout".to_owned())?
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&buffer);
    if text.is_empty() {
        return Err("the connection was closed".to_owned());
    }
    text.split_whitespace().nth(1).and_then(|status| status.parse().ok()).ok_or_else(|| "no status line".to_owned())
}

/// ts: inactive transports retain their lease while rejecting connections at the socket boundary
#[tokio::test(flavor = "multi_thread")]
async fn inactive_transports_retain_their_lease_while_rejecting_connections_at_the_socket_boundary() {
    let lan = Fixture::new(FixtureOptions { mode: Some(ConnectionMode::Lan), ..FixtureOptions::default() }).await;
    let tailscale =
        Fixture::new(FixtureOptions { mode: Some(ConnectionMode::Tailscale), ..FixtureOptions::default() }).await;
    within(lan.service.set_enabled(true)).await.unwrap();
    within(tailscale.service.set_enabled(true)).await.unwrap();
    assert!(plain_health(lan.persisted_port() + 1).await.is_err(), "the inactive companion closes the connection");
    assert!(plain_health(tailscale.persisted_port()).await.is_err(), "the inactive LAN listener closes the connection");
    assert!(lan.running().await);
    assert!(tailscale.running().await);
    lan.cleanup().await;
    tailscale.cleanup().await;
}

// ---------------------------------------------------------------------------
// v0.3: Tailscale, endpoint repair and connection requests
// ---------------------------------------------------------------------------

use std::collections::BTreeMap;

use aiden_remote_crypto::{
    MatchCodeInput, PairingRequestEnvelope, PairingRequestNonce, generate_pairing_request_key_pair,
    pairing_request_match_code,
};
use aiden_remote_host::pairing_requests::{PairingRequestDecision, PairingRequestState, open_pairing_request_grant};
use aiden_remote_server::tailscale::route::{
    TailscaleHandler, TailscaleStatus as ServeStatus, TailscaleTcpListener, TailscaleWebListener,
};

fn loopback(port: u32) -> String {
    format!("http://127.0.0.1:{}/api/aiden/v1", port + 1)
}

fn legacy_loopback(port: u32) -> String {
    format!("http://127.0.0.1:{}", port + 1)
}

/// A `tailscale serve status --json` document with Aiden's handler on HTTPS 443.
fn serve_status(target: &str, tcp_https: bool) -> ServeStatus {
    let mut status = ServeStatus::default();
    if tcp_https {
        status.tcp.insert("443".to_owned(), TailscaleTcpListener { https: Some(true) });
    }
    let mut handlers = BTreeMap::new();
    handlers.insert("/api/aiden/v1".to_owned(), TailscaleHandler { proxy: Some(target.to_owned()) });
    status.web.insert("aiden.tailnet.ts.net:443".to_owned(), TailscaleWebListener { handlers, funnel: None });
    status
}

fn pending_outcome(operation: &str, target: &str, previous: Option<&str>) -> aiden_json::Object {
    let mut value = aiden_json::json!({
        "operation": operation,
        "target": target,
        "beforeFingerprint": "a".repeat(64),
        "preservedFingerprint": "b".repeat(64),
        "normalizeListenerScaffolding": false,
        "createdAt": 1_000,
    });
    if let Some(previous) = previous
        && let Some(object) = value.as_object_mut()
    {
        object.insert("previousTarget", previous.into());
    }
    value.as_object().cloned().unwrap()
}

impl Fixture {
    async fn lan_client(&self) -> Client {
        self.service.set_enabled(true).await.unwrap();
        let ca_pem = self.ca_pem.lock().unwrap().clone();
        Client::new(&ca_pem, SocketAddr::from(([127, 0, 0, 1], u16::try_from(self.persisted_port()).unwrap())))
    }
}

/// A request sender over either listener (TLS on LAN, plain HTTP through the Serve loopback).
enum Sender<'a> {
    Tls(&'a Client),
    Plain(u16),
}

impl Sender<'_> {
    async fn json(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&Value>) -> (u16, Value) {
        let encoded = body.map(aiden_json::to_string);
        match self {
            Sender::Tls(client) => {
                let mut all: Vec<(&str, &str)> = headers.to_vec();
                if encoded.is_some() {
                    all.push(("content-type", "application/json"));
                }
                let response = client.send(method, path, &all, encoded.as_ref().map(String::as_bytes)).await;
                (response.status, aiden_json::parse(std::str::from_utf8(&response.decoded()).unwrap()).unwrap())
            }
            Sender::Plain(port) => plain_json(*port, method, path, headers, encoded.as_deref()).await,
        }
    }
}

/// One plain-HTTP JSON request through the loopback companion.
async fn plain_json(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port))).await.unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!("content-type: application/json\r\ncontent-length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    if let Some(body) = body {
        stream.write_all(body.as_bytes()).await.unwrap();
    }
    stream.flush().await.unwrap();
    let mut buffer = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut buffer)).await.unwrap().unwrap();
    let text = String::from_utf8_lossy(&buffer);
    let status = text.split_whitespace().nth(1).and_then(|value| value.parse().ok()).unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
    let body = if text.contains("transfer-encoding: chunked") { dechunk(body) } else { body.to_owned() };
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
}

/// Joins a chunked HTTP body.
fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let Ok(size) = usize::from_str_radix(size.trim(), 16) else { break };
        if size == 0 {
            break;
        }
        if tail.len() < size + 2 {
            break;
        }
        out.push_str(&tail[..size]);
        rest = &tail[size + 2..];
    }
    out
}

/// The requester's half of a connection request, as the peer client builds it.
struct RequestedConnection {
    keys: aiden_remote_crypto::PairingRequestKeyPair,
    request_id: String,
    secret: String,
    requester_nonce: Vec<u8>,
    host_nonce: String,
}

async fn request_connection(sender: &Sender<'_>, device_name: &str) -> RequestedConnection {
    let keys = generate_pairing_request_key_pair(&CountingRandom::default()).unwrap();
    let body =
        aiden_json::json!({ "deviceName": device_name, "deviceType": "mac", "publicKey": keys.public_key.as_str() });
    let (status, created) = sender.json("POST", "/api/aiden/v1/pairing/requests", &[], Some(&body)).await;
    assert_eq!(status, 201, "{created:?}");
    let request_id = text(&created, "requestId");
    let secret = text(&created, "pollSecret");
    let requester_nonce = vec![3u8; 32];
    let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&requester_nonce);
    let reveal = aiden_json::json!({ "requesterNonce": nonce });
    let (status, revealed) = sender
        .json(
            "POST",
            &format!("/api/aiden/v1/pairing/requests/{request_id}/reveal"),
            &[("aiden-pairing-secret", secret.as_str())],
            Some(&reveal),
        )
        .await;
    assert_eq!(status, 200, "{revealed:?}");
    let host_nonce = text(&revealed, "hostNonce");
    RequestedConnection { keys, request_id, secret, requester_nonce, host_nonce }
}

/// ts: Tailscale connect ownership persists only after connect and explicit disable clears only it
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_connect_ownership_persists_only_after_connect_and_explicit_disable_clears_only_it() {
    let app = Fixture::mode(ConnectionMode::Both).await;
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    app.service.connect_tailscale().await.unwrap();
    assert_eq!(app.tailscale.connects.load(Ordering::SeqCst), 1);
    assert_eq!(*app.tailscale.targets.lock().unwrap(), vec![loopback(app.persisted_port())]);
    assert_eq!(
        app.persisted().get("tailscaleOwnership").map(|value| text(value, "path")),
        Some("/api/aiden/v1".to_owned())
    );
    app.service.set_enabled(false).await.unwrap();
    assert_eq!(app.tailscale.disconnects.load(Ordering::SeqCst), 1);
    assert!(app.persisted().get("tailscaleOwnership").is_none_or(Value::is_null));
    assert!(!app.persisted_enabled());
    app.cleanup().await;
}

/// ts: Tailscale operator denial resolves as a settings latch instead of rejecting connect
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_operator_denial_resolves_as_a_settings_latch_instead_of_rejecting_connect() {
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        connect_fails_with: Some("tailscale_permission_denied"),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    app.service.connect_tailscale().await.unwrap();
    let status = app.service.status().await.unwrap();
    assert_eq!(status.tailscale_error_code.as_deref(), Some("permission_denied"));
    assert!(!status.tailscale_connected);
    assert!(app.persisted().get("tailscaleOwnership").is_none_or(Value::is_null));
    assert_eq!(app.tailscale.connects.load(Ordering::SeqCst), 1);
    app.cleanup().await;
}

/// ts: Tailscale operator denial latch clears after a successful connect
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_operator_denial_latch_clears_after_a_successful_connect() {
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        connect_fails_with: Some("tailscale_permission_denied"),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    app.service.connect_tailscale().await.unwrap();
    assert_eq!(app.service.status().await.unwrap().tailscale_error_code.as_deref(), Some("permission_denied"));
    app.tailscale.succeed_connects();
    app.service.connect_tailscale().await.unwrap();
    assert_eq!(app.service.status().await.unwrap().tailscale_error_code, None);
    assert_eq!(
        app.persisted().get("tailscaleOwnership").map(|value| text(value, "path")),
        Some("/api/aiden/v1".to_owned())
    );
    app.cleanup().await;
}

/// ts: Tailscale connect removes only a persisted origin-only route before canonical migration
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_connect_removes_only_a_persisted_origin_only_route_before_canonical_migration() {
    let app = Fixture::mode(ConnectionMode::Both).await;
    let legacy = legacy_loopback(app.persisted_port());
    app.state
        .commit_tailscale_outcome(Some(aiden_remote_host::state::TailscaleOwnership {
            path: "/api/aiden/v1".to_owned(),
            target: legacy.clone(),
        }))
        .await
        .unwrap();
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    app.service.connect_tailscale().await.unwrap();
    assert_eq!(*app.tailscale.disconnect_targets.lock().unwrap(), vec![legacy.clone()]);
    assert_eq!(*app.tailscale.targets.lock().unwrap(), vec![format!("{legacy}/api/aiden/v1")]);
    assert_eq!(
        app.persisted().get("tailscaleOwnership").map(|value| text(value, "target")),
        Some(format!("{legacy}/api/aiden/v1"))
    );
    app.cleanup().await;
}

/// ts: Tailscale connect repoints an exactly owned pre-migration development route
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_connect_repoints_an_exactly_owned_pre_migration_development_route() {
    let ports = available_port_pairs(2);
    let (legacy_port, migrated_port) = (ports[0], ports[1]);
    let legacy = loopback(legacy_port);
    let migrated = loopback(migrated_port);
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(migrated_port),
        initial: Some(Arc::new({
            let legacy = legacy.clone();
            move |state| {
                state.lan_port_committed = true;
                state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                    path: "/api/aiden/v1".to_owned(),
                    target: legacy.clone(),
                });
            }
        })),
        serve_status: Some(serve_status(&legacy, true)),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    app.service.connect_tailscale().await.unwrap();
    assert_eq!(*app.tailscale.disconnect_targets.lock().unwrap(), vec![legacy]);
    assert_eq!(*app.tailscale.targets.lock().unwrap(), vec![migrated.clone()]);
    assert_eq!(app.persisted().get("tailscaleOwnership").map(|value| text(value, "target")), Some(migrated));
    app.cleanup().await;
}

/// ts: Tailscale disconnect clears an exactly owned pre-migration development route
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_disconnect_clears_an_exactly_owned_pre_migration_development_route() {
    let ports = available_port_pairs(2);
    let (legacy_port, migrated_port) = (ports[0], ports[1]);
    let legacy = loopback(legacy_port);
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(migrated_port),
        initial: Some(Arc::new({
            let legacy = legacy.clone();
            move |state| {
                state.lan_port_committed = true;
                state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                    path: "/api/aiden/v1".to_owned(),
                    target: legacy.clone(),
                });
            }
        })),
        serve_status: Some(serve_status(&legacy, true)),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    app.service.disconnect_tailscale().await.unwrap();
    assert_eq!(*app.tailscale.disconnect_targets.lock().unwrap(), vec![legacy]);
    assert!(app.persisted().get("tailscaleOwnership").is_none_or(Value::is_null));
    app.cleanup().await;
}

/// ts: Tailscale takeover review stays main-owned and persists only after confirmed takeover
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_takeover_review_stays_main_owned_and_persists_only_after_confirmed_takeover() {
    let assessment = RouteAssessment { state: "other_aiden_stale".to_owned(), error_code: None };
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        takeover: true,
        assessment: None,
        inspection: Some(aiden_remote_server::access::RouteInspection {
            connection_status: TailscaleStatus {
                installed: true,
                dns_name: Some("aiden.tailnet.ts.net".to_owned()),
                https_available: Some(true),
                ..TailscaleStatus::default()
            },
            assessment,
        }),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    assert_eq!(app.service.status().await.unwrap().tailscale_route_state, "other_aiden_stale");
    let review = app.service.review_tailscale_takeover().await.unwrap();
    assert!(app.persisted().get("tailscaleOwnership").is_none_or(Value::is_null));
    app.service.take_over_tailscale(&review.token).await.unwrap();
    let persisted = app.persisted();
    let ownership = persisted.get("tailscaleOwnership").unwrap();
    assert_eq!(text(ownership, "path"), "/api/aiden/v1");
    assert_eq!(text(ownership, "target"), loopback(app.persisted_port()));
    app.cleanup().await;
}

/// ts: Funnel and unavailable owned routes are not presented or paired as connected
#[tokio::test(flavor = "multi_thread")]
async fn funnel_and_unavailable_owned_routes_are_not_presented_or_paired_as_connected() {
    for (state, error_code) in
        [("funnel_conflict", None), ("owned", Some("not_connected")), ("owned", Some("https_unavailable"))]
    {
        let app = Fixture::new(FixtureOptions {
            mode: Some(ConnectionMode::Both),
            assessment: Some(state),
            assessment_error: error_code,
            initial: Some(Arc::new(|state: &mut StateDocument| {
                let target = loopback(state.lan_port);
                state.tailscale_ownership =
                    Some(aiden_remote_host::state::TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target });
            })),
            ..FixtureOptions::default()
        })
        .await;
        app.service.set_enabled(true).await.unwrap();
        let status = app.service.status().await.unwrap();
        assert_eq!(status.tailscale_route_state, state);
        assert!(!status.tailscale_connected);
        let error = app.service.begin_pairing(PairingTransport::Tailscale).await.unwrap_err();
        assert!(message(&error).contains("not privately connected"), "{error}");
        app.cleanup().await;
    }
}

/// ts: a persisted Tailscale handler without TCP 443 HTTPS is neither connected nor pairable
#[tokio::test(flavor = "multi_thread")]
async fn a_persisted_tailscale_handler_without_tcp_443_https_is_neither_connected_nor_pairable() {
    let port = available_port_pair();
    let mut serve = serve_status(&loopback(port), false);
    serve.tcp.clear();
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(port),
        initial: Some(Arc::new(move |state: &mut StateDocument| {
            state.lan_port_committed = true;
            state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                path: "/api/aiden/v1".to_owned(),
                target: loopback(port),
            });
        })),
        serve_status: Some(serve),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    let status = app.service.status().await.unwrap();
    assert!(!status.tailscale_connected);
    assert_eq!(status.tailscale_route_state, "unavailable");
    let error = app.service.begin_pairing(PairingTransport::Tailscale).await.unwrap_err();
    assert!(message(&error).contains("not privately connected"), "{error}");
    app.cleanup().await;
}

/// ts: a durable unknown Tailscale outcome blocks pairing until explicit reconciliation
#[tokio::test(flavor = "multi_thread")]
async fn a_durable_unknown_tailscale_outcome_blocks_pairing_until_explicit_reconciliation() {
    let port = available_port_pair();
    let target = loopback(port);
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(port),
        initial: Some(Arc::new({
            let target = target.clone();
            move |state: &mut StateDocument| {
                state.tailscale_pending_outcome = Some(pending_outcome("connect", &target, None));
            }
        })),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    assert_eq!(app.service.status().await.unwrap().tailscale_route_state, "reconciliation_required");
    let error = app.service.begin_pairing(PairingTransport::Tailscale).await.unwrap_err();
    assert!(message(&error).contains("Verify the previous Tailscale route update"), "{error}");
    app.service.reconcile_tailscale().await.unwrap();
    assert_eq!(app.tailscale.reconciles.load(Ordering::SeqCst), 1);
    let ownership = app.persisted().get("tailscaleOwnership").cloned().unwrap();
    assert_eq!(text(&ownership, "path"), "/api/aiden/v1");
    assert_eq!(text(&ownership, "target"), target);
    assert!(app.persisted().get("tailscalePendingOutcome").is_none_or(Value::is_null));
    app.cleanup().await;
}

/// ts: a pending disconnect blocks every direct Tailscale operation and pairing until reconciliation
#[tokio::test(flavor = "multi_thread")]
async fn a_pending_disconnect_blocks_every_direct_tailscale_operation_and_pairing_until_reconciliation() {
    let port = available_port_pair();
    let target = loopback(port);
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(port),
        takeover: true,
        initial: Some(Arc::new({
            let target = target.clone();
            move |state: &mut StateDocument| {
                state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                    path: "/api/aiden/v1".to_owned(),
                    target: target.clone(),
                });
                state.tailscale_pending_outcome = Some(pending_outcome("disconnect", &target, Some(&target)));
            }
        })),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    let error = app.service.connect_tailscale().await.unwrap_err();
    assert!(message(&error).contains("tailscale_reconciliation_required"), "{error}");
    let error = app.service.disconnect_tailscale().await.unwrap_err();
    assert!(message(&error).contains("tailscale_reconciliation_required"), "{error}");
    let error = app.service.review_tailscale_takeover().await.unwrap_err();
    assert!(message(&error).contains("tailscale_reconciliation_required"), "{error}");
    let error = app.service.take_over_tailscale(&"A".repeat(32)).await.unwrap_err();
    assert!(message(&error).contains("tailscale_reconciliation_required"), "{error}");
    let error = app.service.begin_pairing(PairingTransport::Tailscale).await.unwrap_err();
    assert!(message(&error).contains("Verify the previous Tailscale route update"), "{error}");
    app.service.reconcile_tailscale().await.unwrap();
    assert!(app.persisted().get("tailscaleOwnership").is_none_or(Value::is_null));
    assert!(app.persisted().get("tailscalePendingOutcome").is_none_or(Value::is_null));
    app.cleanup().await;
}

/// ts: a canonical Serve target owned elsewhere is excluded from fresh allocation
#[tokio::test(flavor = "multi_thread")]
async fn a_canonical_serve_target_owned_elsewhere_is_excluded_from_fresh_allocation() {
    let ports = available_port_pairs(2);
    let (reserved_port, fallback_port) = (ports[0], ports[1]);
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(reserved_port),
        port_candidates: Some(vec![reserved_port, fallback_port]),
        serve_status: Some(serve_status(&loopback(reserved_port), true)),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    assert_eq!(app.persisted_port(), fallback_port);
    assert_eq!(app.bonjour.ports(), [u16::try_from(fallback_port).unwrap()]);
    app.cleanup().await;
}

/// ts: all exact Aiden Serve targets are reserved even with ambiguous authorities and either pair half
#[tokio::test(flavor = "multi_thread")]
async fn all_exact_aiden_serve_targets_are_reserved_even_with_ambiguous_authorities_and_either_pair_half() {
    let ports = available_port_pairs(3);
    let (first_port, second_port, fallback_port) = (ports[0], ports[1], ports[2]);
    let mut serve = ServeStatus::default();
    let mut first = BTreeMap::new();
    first.insert(
        "/api/aiden/v1".to_owned(),
        TailscaleHandler { proxy: Some(format!("http://localhost:{}/api/aiden/v1", first_port + 1)) },
    );
    serve.web.insert("malformed authority".to_owned(), TailscaleWebListener { handlers: first, funnel: None });
    let mut second = BTreeMap::new();
    second.insert(
        "/api/aiden/v1".to_owned(),
        TailscaleHandler { proxy: Some(format!("http://127.0.0.1:{second_port}")) },
    );
    serve.web.insert("second.tailnet.ts.net:443".to_owned(), TailscaleWebListener { handlers: second, funnel: None });
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(first_port),
        port_candidates: Some(vec![first_port, second_port, fallback_port]),
        serve_status: Some(serve),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    assert_eq!(app.persisted_port(), fallback_port);
    app.cleanup().await;
}

/// ts: an exact live legacy Serve owner restarts and reaches canonical migration
#[tokio::test(flavor = "multi_thread")]
async fn an_exact_live_legacy_serve_owner_restarts_and_reaches_canonical_migration() {
    let port = available_port_pair();
    let legacy = legacy_loopback(port);
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(port),
        initial: Some(Arc::new({
            let legacy = legacy.clone();
            move |state: &mut StateDocument| {
                state.lan_port_committed = true;
                state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                    path: "/api/aiden/v1".to_owned(),
                    target: legacy.clone(),
                });
            }
        })),
        serve_status: Some(serve_status(&legacy, true)),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_enabled(true).await.unwrap();
    assert_eq!(app.persisted_port(), port);
    app.service.connect_tailscale().await.unwrap();
    assert_eq!(*app.tailscale.disconnect_targets.lock().unwrap(), vec![legacy.clone()]);
    assert_eq!(*app.tailscale.targets.lock().unwrap(), vec![format!("{legacy}/api/aiden/v1")]);
    app.cleanup().await;
}

/// ts: a paired profile fails closed with typed remediation instead of moving its endpoint
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_profile_fails_closed_with_typed_remediation_instead_of_moving_its_endpoint() {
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
    let issued = app.state.issue_device(issue_phone("Previous iPhone")).await.unwrap();
    let error = app.service.set_enabled(true).await.unwrap_err();
    assert!(matches!(error, AccessError::PortInUse { lan_port } if lan_port == paired_port), "{error}");
    let status = app.service.status().await.unwrap();
    assert_eq!(status.error_code.as_deref(), Some("remote_port_in_use"));
    assert!(status.error.as_deref().unwrap_or_default().contains("Stop the other Aiden profile"));
    assert!(!status.error.as_deref().unwrap_or_default().contains("EADDRINUSE"));
    assert_eq!(app.persisted_port(), paired_port);
    assert_eq!(app.persisted().get("lanPortCommitted").and_then(Value::as_bool), Some(false));
    assert_eq!(app.bonjour.starts.load(Ordering::SeqCst), 0);
    assert!(can_bind_lan(alternate_port));
    assert!(app.state.revoke_device(&issued.device.id).await.unwrap());
    app.service.set_enabled(true).await.unwrap();
    assert_eq!(app.persisted_port(), alternate_port);
    assert_eq!(app.persisted().get("lanPortCommitted").and_then(Value::as_bool), Some(true));
    assert_eq!(app.bonjour.ports(), [u16::try_from(alternate_port).unwrap()]);
    app.cleanup().await;
    drop(blocker);
}

/// ts: a paired profile moves only after explicit endpoint repair
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_profile_moves_only_after_explicit_endpoint_repair() {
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
    assert!(matches!(app.service.set_enabled(true).await.unwrap_err(), AccessError::PortInUse { .. }));
    app.service.move_to_available_port().await.unwrap();
    let status = app.service.status().await.unwrap();
    assert!(status.running);
    assert!(status.enabled);
    assert_eq!(status.error_code, None);
    assert_eq!(app.persisted_port(), alternate_port);
    assert_eq!(app.persisted().get("lanPortCommitted").and_then(Value::as_bool), Some(true));
    app.cleanup().await;
    drop(blocker);
}

/// ts: explicit endpoint repair fails closed when Tailscale routes cannot be inventoried
#[tokio::test(flavor = "multi_thread")]
async fn explicit_endpoint_repair_fails_closed_when_tailscale_routes_cannot_be_inventoried() {
    let ports = available_port_pairs(2);
    let (paired_port, alternate_port) = (ports[0], ports[1]);
    let blocker = reserve_port(paired_port, "[::]");
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(paired_port),
        port_candidates: Some(vec![paired_port, alternate_port]),
        status_failure_at_call: Some(2),
        ..FixtureOptions::default()
    })
    .await;
    app.state.issue_device(issue_phone("Previous iPhone")).await.unwrap();
    assert!(matches!(app.service.set_enabled(true).await.unwrap_err(), AccessError::PortInUse { .. }));
    let error = app.service.move_to_available_port().await.unwrap_err();
    assert!(message(&error).contains("verify existing Tailscale routes"), "{error}");
    let status = app.service.status().await.unwrap();
    assert_eq!(status.error_code.as_deref(), Some("remote_port_in_use"));
    assert_eq!(app.persisted_port(), paired_port);
    assert!(can_bind_lan(alternate_port));
    app.cleanup().await;
    drop(blocker);
}

/// ts: explicit endpoint repair refuses to orphan an owned Tailscale route
#[tokio::test(flavor = "multi_thread")]
async fn explicit_endpoint_repair_refuses_to_orphan_an_owned_tailscale_route() {
    let ports = available_port_pairs(2);
    let (paired_port, alternate_port) = (ports[0], ports[1]);
    let blocker = reserve_port(paired_port, "[::]");
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(paired_port),
        port_candidates: Some(vec![paired_port, alternate_port]),
        initial: Some(Arc::new(move |state: &mut StateDocument| {
            state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                path: "/api/aiden/v1".to_owned(),
                target: loopback(paired_port),
            });
        })),
        ..FixtureOptions::default()
    })
    .await;
    assert!(matches!(app.service.set_enabled(true).await.unwrap_err(), AccessError::PortInUse { .. }));
    let error = app.service.move_to_available_port().await.unwrap_err();
    assert!(message(&error).contains("Disconnect this profile's Tailscale Serve route"), "{error}");
    assert_eq!(app.persisted_port(), paired_port);
    assert!(can_bind_lan(alternate_port));
    app.cleanup().await;
    drop(blocker);
}

/// ts: single-transport profiles lease the inactive half and retain the pair when enabling both
#[tokio::test(flavor = "multi_thread")]
async fn single_transport_profiles_lease_the_inactive_half_and_retain_the_pair_when_enabling_both() {
    let ports = available_port_pairs(4);
    let (lan_port, lan_fallback, tailscale_port, tailscale_fallback) = (ports[0], ports[1], ports[2], ports[3]);
    let loopback_blocker = reserve_port(lan_port + 1, "127.0.0.1");
    let lan_blocker = reserve_port(tailscale_port, "[::]");
    let lan = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Lan),
        lan_port: Some(lan_port),
        port_candidates: Some(vec![lan_port, lan_fallback]),
        ..FixtureOptions::default()
    })
    .await;
    let tailscale = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Tailscale),
        lan_port: Some(tailscale_port),
        port_candidates: Some(vec![tailscale_port, tailscale_fallback]),
        ..FixtureOptions::default()
    })
    .await;
    lan.service.set_enabled(true).await.unwrap();
    tailscale.service.set_enabled(true).await.unwrap();
    assert_eq!(lan.persisted_port(), lan_fallback);
    assert_eq!(tailscale.persisted_port(), tailscale_fallback);
    drop(loopback_blocker);
    drop(lan_blocker);
    lan.service.set_connection_mode(ConnectionMode::Both).await.unwrap();
    tailscale.service.set_connection_mode(ConnectionMode::Both).await.unwrap();
    assert_eq!(lan.persisted_port(), lan_fallback);
    assert_eq!(tailscale.persisted_port(), tailscale_fallback);
    assert_eq!(lan.identity_loads.load(Ordering::SeqCst), 1);
    assert_eq!(tailscale.identity_loads.load(Ordering::SeqCst), 1);
    lan.cleanup().await;
    tailscale.cleanup().await;
}

/// A keep-alive health request over TLS, leaving the socket open.
async fn keep_alive_tls(client: &Client) -> tokio_rustls::client::TlsStream<tokio::net::TcpStream> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = client.connect().await;
    stream.write_all(b"GET /api/aiden/v1/health HTTP/1.1\r\nhost: localhost\r\n\r\n").await.unwrap();
    stream.flush().await.unwrap();
    let mut buffer = vec![0u8; 4096];
    let read = stream.read(&mut buffer).await.unwrap();
    assert!(String::from_utf8_lossy(&buffer[..read]).contains("200"));
    stream
}

/// A keep-alive health request over plain HTTP, leaving the socket open.
async fn keep_alive_plain(port: u16) -> tokio::net::TcpStream {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port))).await.unwrap();
    stream.write_all(b"GET /api/aiden/v1/health HTTP/1.1\r\nhost: localhost\r\n\r\n").await.unwrap();
    stream.flush().await.unwrap();
    let mut buffer = vec![0u8; 4096];
    let read = stream.read(&mut buffer).await.unwrap();
    assert!(String::from_utf8_lossy(&buffer[..read]).contains("200"));
    stream
}

/// Whether `read` reaches end of stream (or an error) within two seconds.
async fn closed(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> bool {
    use tokio::io::AsyncReadExt as _;
    let mut buffer = [0u8; 8];
    matches!(
        tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buffer)).await,
        Ok(Ok(0)) | Ok(Err(_)) | Err(_)
    )
}

/// ts: mode transitions terminate keep-alive sockets accepted by the newly inactive transport
#[tokio::test(flavor = "multi_thread")]
async fn mode_transitions_terminate_keep_alive_sockets_accepted_by_the_newly_inactive_transport() {
    let app = Fixture::mode(ConnectionMode::Both).await;
    let client = app.lan_client().await;
    let port = u16::try_from(app.persisted_port()).unwrap();
    let mut lan_socket = keep_alive_tls(&client).await;
    let mut tailscale_socket = keep_alive_plain(port + 1).await;

    app.service.set_connection_mode(ConnectionMode::Tailscale).await.unwrap();
    assert!(closed(&mut lan_socket).await, "the LAN keep-alive socket was terminated");
    // The companion still serves: a second request on the same socket answers.
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tailscale_socket.write_all(b"GET /api/aiden/v1/health HTTP/1.1\r\nhost: localhost\r\n\r\n").await.unwrap();
        tailscale_socket.flush().await.unwrap();
        let mut buffer = vec![0u8; 4096];
        let read = tailscale_socket.read(&mut buffer).await.unwrap();
        assert!(String::from_utf8_lossy(&buffer[..read]).contains("200"));
    }

    app.service.set_connection_mode(ConnectionMode::Lan).await.unwrap();
    assert!(closed(&mut tailscale_socket).await, "the companion keep-alive socket was terminated");
    app.cleanup().await;
}

/// ts: LAN-only and Tailscale-only profiles racing for one pair cannot split its ownership
#[tokio::test(flavor = "multi_thread")]
async fn lan_only_and_tailscale_only_profiles_racing_for_one_pair_cannot_split_its_ownership() {
    let ports = available_port_pairs(2);
    let (first_port, second_port) = (ports[0], ports[1]);
    let lan = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Lan),
        lan_port: Some(first_port),
        port_candidates: Some(vec![first_port, second_port]),
        ..FixtureOptions::default()
    })
    .await;
    let tailscale = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Tailscale),
        lan_port: Some(first_port),
        port_candidates: Some(vec![first_port, second_port]),
        ..FixtureOptions::default()
    })
    .await;
    let (first, second) = tokio::join!(lan.service.set_enabled(true), tailscale.service.set_enabled(true));
    first.unwrap();
    second.unwrap();
    let ports: std::collections::BTreeSet<u32> =
        [lan.persisted_port(), tailscale.persisted_port()].into_iter().collect();
    assert_eq!(ports, [first_port, second_port].into_iter().collect());
    lan.cleanup().await;
    tailscale.cleanup().await;
}

/// ts: an enabled mode transition never releases its pair to a competing fresh profile
#[tokio::test(flavor = "multi_thread")]
async fn an_enabled_mode_transition_never_releases_its_pair_to_a_competing_fresh_profile() {
    let ports = available_port_pairs(2);
    let (owned_port, fallback_port) = (ports[0], ports[1]);
    let incumbent = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Lan),
        lan_port: Some(owned_port),
        port_candidates: Some(vec![owned_port, fallback_port]),
        ..FixtureOptions::default()
    })
    .await;
    let competitor = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Tailscale),
        lan_port: Some(owned_port),
        port_candidates: Some(vec![owned_port, fallback_port]),
        ..FixtureOptions::default()
    })
    .await;
    incumbent.service.set_enabled(true).await.unwrap();
    incumbent.service.set_connection_mode(ConnectionMode::Both).await.unwrap();
    competitor.service.set_enabled(true).await.unwrap();
    assert_eq!(incumbent.persisted_port(), owned_port);
    assert_eq!(competitor.persisted_port(), fallback_port);
    assert_eq!(incumbent.identity_loads.load(Ordering::SeqCst), 1);
    incumbent.cleanup().await;
    competitor.cleanup().await;
}

/// ts: guided setup checks Tailscale prerequisites without changing access
#[tokio::test(flavor = "multi_thread")]
async fn guided_setup_checks_tailscale_prerequisites_without_changing_access() {
    let f = Fixture::new(FixtureOptions {
        inspection: Some(aiden_remote_server::access::RouteInspection {
            connection_status: TailscaleStatus { installed: false, ..TailscaleStatus::default() },
            assessment: RouteAssessment { state: "unavailable".to_owned(), error_code: None },
        }),
        ..FixtureOptions::default()
    })
    .await;
    let before = f.state.snapshot().await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap_err();
    assert!(message(&error).contains("tailscale_not_installed"), "{error}");
    assert_eq!(f.state.snapshot().await.unwrap(), before);
    assert_eq!(f.tailscale.connects.load(Ordering::SeqCst), 0);
    assert_eq!(f.bonjour.starts.load(Ordering::SeqCst), 0);
    f.cleanup().await;
}

/// ts: guided Tailscale setup enables the owned route and returns a sealed code
#[tokio::test(flavor = "multi_thread")]
async fn guided_tailscale_setup_enables_the_owned_route_and_returns_a_sealed_code() {
    let f = Fixture::new(FixtureOptions { assessment: Some("owned"), ..FixtureOptions::default() }).await;
    let pairing = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap();
    assert!(!pairing.qr_payload.is_empty());
    assert_eq!(f.tailscale.connects.load(Ordering::SeqCst), 1);
    let state = f.state.snapshot().await.unwrap();
    assert_eq!(state.connection_mode, ConnectionMode::Tailscale);
    assert!(state.tailscale_ownership.is_some());
    f.cleanup().await;
}

/// ts: a failed fresh Tailscale pairing restores the original connection mode
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_fresh_tailscale_pairing_restores_the_original_connection_mode() {
    let f = Fixture::new(FixtureOptions { assessment: Some("unrelated_conflict"), ..FixtureOptions::default() }).await;
    let before = f.state.snapshot().await.unwrap();
    f.service.setup_pairing(PairingTransport::Tailscale, &SetupReview::from(&before), None).await.unwrap_err();
    let after = f.state.snapshot().await.unwrap();
    assert!(!after.enabled);
    assert_eq!(after.connection_mode, before.connection_mode);
    assert!(after.tailscale_ownership.is_none());
    assert!(!f.running().await);
    f.cleanup().await;
}

/// ts: a route-cleanup failure still disables fresh local access and restores its mode
#[tokio::test(flavor = "multi_thread")]
async fn a_route_cleanup_failure_still_disables_fresh_local_access_and_restores_its_mode() {
    let f = Fixture::new(FixtureOptions {
        assessment: Some("unrelated_conflict"),
        fail_tailscale_disconnect: true,
        ..FixtureOptions::default()
    })
    .await;
    let before = f.state.snapshot().await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap_err();
    assert!(
        message(&error).contains("Local access was turned off, but the new Tailscale route could not be removed"),
        "{error}"
    );
    let after = f.state.snapshot().await.unwrap();
    assert!(!after.enabled);
    assert_eq!(after.connection_mode, before.connection_mode);
    assert!(after.tailscale_ownership.is_some());
    assert!(!f.running().await);
    assert_eq!(f.tailscale.disconnects.load(Ordering::SeqCst), 1);
    f.cleanup().await;
}

/// ts: a route-cleanup failure preserves existing local access and reports that outcome
#[tokio::test(flavor = "multi_thread")]
async fn a_route_cleanup_failure_preserves_existing_local_access_and_reports_that_outcome() {
    let f = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        assessment: Some("unrelated_conflict"),
        fail_tailscale_disconnect: true,
        ..FixtureOptions::default()
    })
    .await;
    f.service.set_enabled(true).await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap_err();
    assert!(message(&error).contains("Existing local access stayed on"), "{error}");
    let after = f.state.snapshot().await.unwrap();
    assert!(after.enabled);
    assert_eq!(after.connection_mode, ConnectionMode::Both);
    assert!(after.tailscale_ownership.is_some());
    assert!(f.running().await);
    assert_eq!(f.tailscale.disconnects.load(Ordering::SeqCst), 1);
    f.cleanup().await;
}

/// ts: guided setup preserves an uncertain external route for explicit reconciliation
#[tokio::test(flavor = "multi_thread")]
async fn guided_setup_preserves_an_uncertain_external_route_for_explicit_reconciliation() {
    let port = available_port_pair();
    let f = Fixture::new(FixtureOptions {
        lan_port: Some(port),
        initial: Some(Arc::new(move |state: &mut StateDocument| {
            state.tailscale_pending_outcome = Some(pending_outcome("connect", &loopback(port), None));
        })),
        ..FixtureOptions::default()
    })
    .await;
    let before = f.state.snapshot().await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Lan, &f.review().await, None).await.unwrap_err();
    assert!(message(&error).contains("reconciliation_required"), "{error}");
    assert_eq!(f.state.snapshot().await.unwrap(), before);
    assert_eq!(f.tailscale.disconnects.load(Ordering::SeqCst), 0);
    assert_eq!(f.tailscale.reconciles.load(Ordering::SeqCst), 0);
    f.cleanup().await;
}

/// ts: failed pairing removes only the new route when existing access stays enabled
#[tokio::test(flavor = "multi_thread")]
async fn failed_pairing_removes_only_the_new_route_when_existing_access_stays_enabled() {
    let f = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        assessment: Some("unrelated_conflict"),
        ..FixtureOptions::default()
    })
    .await;
    f.service.set_enabled(true).await.unwrap();
    f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap_err();
    let after = f.state.snapshot().await.unwrap();
    assert!(after.enabled);
    assert_eq!(after.connection_mode, ConnectionMode::Both);
    assert!(after.tailscale_ownership.is_none());
    assert_eq!(f.tailscale.disconnects.load(Ordering::SeqCst), 1);
    f.cleanup().await;
}

/// ts: guided Tailscale setup preserves operator denial and rolls back fresh access
#[tokio::test(flavor = "multi_thread")]
async fn guided_tailscale_setup_preserves_operator_denial_and_rolls_back_fresh_access() {
    let f = Fixture::new(FixtureOptions {
        connect_fails_with: Some("tailscale_permission_denied"),
        ..FixtureOptions::default()
    })
    .await;
    let before = f.state.snapshot().await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap_err();
    assert!(message(&error).contains("tailscale_permission_denied"), "{error}");
    let after = f.state.snapshot().await.unwrap();
    assert!(!after.enabled);
    assert_eq!(after.connection_mode, before.connection_mode);
    assert!(after.tailscale_ownership.is_none());
    assert!(f.service.pairing_status().is_none());
    assert!(!f.running().await);
    f.cleanup().await;
}

/// ts: guided Tailscale TLS failure stays classified while rolling back the new route
#[tokio::test(flavor = "multi_thread")]
async fn guided_tailscale_tls_failure_stays_classified_while_rolling_back_the_new_route() {
    let f = Fixture::new(FixtureOptions {
        assessment: Some("owned"),
        pin_error: Some("connect ECONNREFUSED"),
        ..FixtureOptions::default()
    })
    .await;
    let before = f.state.snapshot().await.unwrap();
    let error = f.service.setup_pairing(PairingTransport::Tailscale, &f.review().await, None).await.unwrap_err();
    assert!(matches!(error, AccessError::TlsEndpoint(_)), "{error}");
    assert_eq!(error.tls_code(), Some("unreachable"));
    let after = f.state.snapshot().await.unwrap();
    assert!(!after.enabled);
    assert_eq!(after.connection_mode, before.connection_mode);
    assert!(after.tailscale_ownership.is_none());
    assert!(f.service.pairing_status().is_none());
    assert_eq!(f.tailscale.disconnects.load(Ordering::SeqCst), 1);
    f.cleanup().await;
}

/// ts: Tailscale pairing TLS probe failures stay classified and create no pairing session
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_pairing_tls_probe_failures_stay_classified_and_create_no_pairing_session() {
    let port = available_port_pair();
    let f = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(port),
        assessment: Some("owned"),
        pin_error: Some("Aiden Remote TLS endpoint timed out."),
        initial: Some(Arc::new(move |state: &mut StateDocument| {
            state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                path: "/api/aiden/v1".to_owned(),
                target: loopback(port),
            });
        })),
        ..FixtureOptions::default()
    })
    .await;
    f.service.set_enabled(true).await.unwrap();
    let error = f.service.begin_pairing(PairingTransport::Tailscale).await.unwrap_err();
    assert!(matches!(error, AccessError::TlsEndpoint(_)), "{error}");
    assert_eq!(error.tls_code(), Some("timed_out"));
    assert!(f.service.pairing_status().is_none());
    f.cleanup().await;
}

/// ts: Tailscale ${errorCode} supersedes an earlier operator denial
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_error_code_supersedes_an_earlier_operator_denial() {
    for error_code in ["not_connected", "https_unavailable", "status_unavailable"] {
        let app = Fixture::new(FixtureOptions {
            mode: Some(ConnectionMode::Both),
            connect_fails_with: Some("tailscale_permission_denied"),
            assessment: Some("available"),
            ..FixtureOptions::default()
        })
        .await;
        app.service.set_enabled(true).await.unwrap();
        app.service.connect_tailscale().await.unwrap();
        assert_eq!(app.service.status().await.unwrap().tailscale_error_code.as_deref(), Some("permission_denied"));
        app.tailscale.set_assessment("unavailable", Some(error_code));
        assert_eq!(app.service.status().await.unwrap().tailscale_error_code.as_deref(), Some(error_code));
        app.cleanup().await;
    }
}

/// The approved envelope as the requester reads it back over HTTP.
fn envelope_of(value: &Value) -> PairingRequestEnvelope {
    PairingRequestEnvelope {
        kind: text(value, "kind"),
        protocol_version: u8::try_from(value.get("protocolVersion").and_then(Value::as_i64).unwrap_or(1)).unwrap(),
        request_id: text(value, "requestId"),
        expires_at: text(value, "expiresAt"),
        host_public_key: text(value, "hostPublicKey"),
        salt: text(value, "salt"),
        nonce: text(value, "nonce"),
        ciphertext: text(value, "ciphertext"),
        tag: text(value, "tag"),
    }
}

async fn identity_for(fixture: &Fixture) -> aiden_remote_tls::TlsIdentity {
    let hostnames = vec!["aiden-test".to_owned(), "aiden-test.local".to_owned()];
    aiden_remote_tls::load_or_create_tls_identity(&aiden_remote_tls::TlsIdentityOptions::new(
        &fixture.directory.join("identity"),
        &hostnames,
        wall_ms(),
    ))
    .unwrap()
}

/// ts: unknown LAN requesters need a current host-opened window and old requests cannot survive renewal
#[tokio::test(flavor = "multi_thread")]
async fn unknown_lan_requesters_need_a_current_host_opened_window_and_old_requests_cannot_survive_renewal() {
    let app = Fixture::new(FixtureOptions { pairing_requests: Some(true), ..FixtureOptions::default() }).await;
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    let client = app.lan_client().await;
    let sender = Sender::Tls(&client);
    let keys = generate_pairing_request_key_pair(&CountingRandom::default()).unwrap();
    let body =
        aiden_json::json!({ "deviceName": "Desk Mac", "deviceType": "mac", "publicKey": keys.public_key.as_str() });
    let (_, refused) = sender.json("POST", "/api/aiden/v1/pairing/requests", &[], Some(&body)).await;
    assert_eq!(text(refused.get("error").unwrap(), "code"), "pairing_closed");
    let first = app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    let request = request_connection(&sender, "Desk Mac").await;
    assert!(app.service.close_pairing(&first.pairing.session_id).await);
    app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    let decision = app
        .service
        .respond_pairing_request(&request.request_id, PairingRequestDecision::Allow)
        .await
        .unwrap()
        .expect("the request still exists");
    assert_eq!(decision.state, PairingRequestState::Cancelled);
    assert_eq!(app.state.list_devices().await.unwrap().len(), 0);
    assert!(app.service.list_pairing_requests().is_empty());
    app.cleanup().await;
}

/// ts: an approved LAN connection request seals a pinned credential that authenticates /server
#[tokio::test(flavor = "multi_thread")]
async fn an_approved_lan_connection_request_seals_a_pinned_credential_that_authenticates_server() {
    let app = Fixture::new(FixtureOptions { pairing_requests: Some(true), ..FixtureOptions::default() }).await;
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    assert_eq!(app.service.status().await.unwrap().accept_pairing_requests, Some(true));
    let client = app.lan_client().await;
    let sender = Sender::Tls(&client);
    let port = u16::try_from(app.persisted_port()).unwrap();
    let identity = identity_for(&app).await;
    let request = request_connection(&sender, "Travel MacBook").await;
    let prompts = app.service.list_pairing_requests();
    let prompt = prompts.first().expect("one prompt");
    assert_eq!(prompt.device_name, "Travel MacBook");
    assert_eq!(prompt.transport.as_str(), "lan");
    assert_eq!(
        prompt.match_code,
        pairing_request_match_code(&MatchCodeInput {
            requester_public_key: &request.keys.public_key,
            server_spki_sha256: &identity.server_spki_sha256,
            request_id: &request.request_id,
            requester_nonce: PairingRequestNonce::Bytes(&request.requester_nonce),
            host_nonce: PairingRequestNonce::Base64Url(&request.host_nonce),
        })
        .unwrap()
    );
    assert!(app.pairing_request_notifications.load(Ordering::SeqCst) > 0);

    let decision = app
        .service
        .respond_pairing_request(&request.request_id, PairingRequestDecision::Allow)
        .await
        .unwrap()
        .expect("approved");
    assert_eq!(decision.state, PairingRequestState::Approved);
    let (status, polled) = sender
        .json(
            "GET",
            &format!("/api/aiden/v1/pairing/requests/{}", request.request_id),
            &[("aiden-pairing-secret", request.secret.as_str())],
            None,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(text(&polled, "state"), "approved");
    let endpoint = format!("https://aiden-test.local:{port}/api/aiden/v1");
    let grant = open_pairing_request_grant(
        &envelope_of(polled.get("envelope").unwrap()),
        &request.request_id,
        &request.keys,
        Some(&endpoint),
        Some(&identity.server_spki_sha256),
    )
    .unwrap();
    assert_eq!(grant.instance_id, text(&app.persisted(), "instanceId"));
    let ca_der = {
        let body: String =
            identity.ca_certificate.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
        base64::engine::general_purpose::STANDARD.decode(body).unwrap()
    };
    assert_eq!(
        grant.ca_certificate_der_base64.as_deref(),
        Some(base64::engine::general_purpose::STANDARD.encode(ca_der).as_str())
    );
    let server = client.get("/api/aiden/v1/server", &grant.credential, &[]).await;
    assert_eq!(server.status, 200);
    let body = server.json();
    assert_eq!(text(&body, "instanceId"), text(&app.persisted(), "instanceId"));
    assert!(
        body.get("features")
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|value| value.as_str() == Some("pairing-requests-v1")))
    );
    app.cleanup().await;
}

/// ts: turning connection requests off persists, cancels open requests and refuses new ones
#[tokio::test(flavor = "multi_thread")]
async fn turning_connection_requests_off_persists_cancels_open_requests_and_refuses_new_ones() {
    let app = Fixture::new(FixtureOptions { pairing_requests: Some(true), ..FixtureOptions::default() }).await;
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    let client = app.lan_client().await;
    let sender = Sender::Tls(&client);
    let open = request_connection(&sender, "Desk Mac").await;
    assert_eq!(app.service.list_pairing_requests().len(), 1);

    app.service.set_accept_pairing_requests(false).await.unwrap();
    assert!(!*app.accepted_pairing_requests.lock().unwrap());
    assert_eq!(app.service.status().await.unwrap().accept_pairing_requests, Some(false));
    assert!(app.service.list_pairing_requests().is_empty());
    let (_, cancelled) = sender
        .json(
            "GET",
            &format!("/api/aiden/v1/pairing/requests/{}", open.request_id),
            &[("aiden-pairing-secret", open.secret.as_str())],
            None,
        )
        .await;
    assert_eq!(text(&cancelled, "state"), "cancelled");
    let keys = generate_pairing_request_key_pair(&CountingRandom::default()).unwrap();
    let body =
        aiden_json::json!({ "deviceName": "Desk Mac", "deviceType": "mac", "publicKey": keys.public_key.as_str() });
    let (status, refused) = sender.json("POST", "/api/aiden/v1/pairing/requests", &[], Some(&body)).await;
    assert_eq!(status, 403);
    assert_eq!(text(refused.get("error").unwrap(), "code"), "pairing_closed");
    let (_, health) = sender.json("GET", "/api/aiden/v1/health?detail=host", &[], None).await;
    assert_eq!(health.get("pairingRequests").and_then(Value::as_bool), Some(false));
    app.cleanup().await;
}

/// ts: a persisted off setting is honoured from the first request after startup
#[tokio::test(flavor = "multi_thread")]
async fn a_persisted_off_setting_is_honoured_from_the_first_request_after_startup() {
    let app = Fixture::new(FixtureOptions { pairing_requests: Some(false), ..FixtureOptions::default() }).await;
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    let client = app.lan_client().await;
    let keys = generate_pairing_request_key_pair(&CountingRandom::default()).unwrap();
    let body =
        aiden_json::json!({ "deviceName": "Desk Mac", "deviceType": "mac", "publicKey": keys.public_key.as_str() });
    let (_, refused) = Sender::Tls(&client).json("POST", "/api/aiden/v1/pairing/requests", &[], Some(&body)).await;
    assert_eq!(text(refused.get("error").unwrap(), "code"), "pairing_closed");
    app.cleanup().await;
}

/// ts: turning Remote access off revokes an approval nobody collected
#[tokio::test(flavor = "multi_thread")]
async fn turning_remote_access_off_revokes_an_approval_nobody_collected() {
    let app = Fixture::new(FixtureOptions { pairing_requests: Some(true), ..FixtureOptions::default() }).await;
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    let client = app.lan_client().await;
    let request = request_connection(&Sender::Tls(&client), "Desk Mac").await;
    app.service.respond_pairing_request(&request.request_id, PairingRequestDecision::Allow).await.unwrap();
    let issued = app.state.list_devices().await.unwrap();
    assert_eq!(issued.len(), 1);
    assert!(issued[0].revoked_at.is_none());
    app.service.set_enabled(false).await.unwrap();
    let after = app.state.list_devices().await.unwrap();
    assert_eq!(after[0].id, issued[0].id);
    assert!(after[0].revoked_at.is_some());
    app.cleanup().await;
}

/// ts: Tailscale connection requests seal the Serve identity and reuse a recent pin probe
#[tokio::test(flavor = "multi_thread")]
async fn tailscale_connection_requests_seal_the_serve_identity_and_reuse_a_recent_pin_probe() {
    let port = available_port_pair();
    // The fixture's endpoint probe answers with this pin.
    let pin = format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([9u8; 32]));
    let app = Fixture::new(FixtureOptions {
        mode: Some(ConnectionMode::Both),
        lan_port: Some(port),
        pairing_requests: Some(true),
        assessment: Some("owned"),
        initial: Some(Arc::new(move |state: &mut StateDocument| {
            state.tailscale_ownership = Some(aiden_remote_host::state::TailscaleOwnership {
                path: "/api/aiden/v1".to_owned(),
                target: loopback(port),
            });
        })),
        ..FixtureOptions::default()
    })
    .await;
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    app.service.begin_pairing(PairingTransport::Tailscale).await.unwrap();
    let loopback_port = u16::try_from(port + 1).unwrap();
    let sender = Sender::Plain(loopback_port);
    let first = request_connection(&sender, "Travel MacBook").await;
    request_connection(&sender, "Travel MacBook").await;
    assert_eq!(app.pin_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        app.service
            .list_pairing_requests()
            .iter()
            .map(|prompt| prompt.transport.as_str().to_owned())
            .collect::<Vec<_>>(),
        vec!["tailscale".to_owned(), "tailscale".to_owned()]
    );
    app.service.respond_pairing_request(&first.request_id, PairingRequestDecision::Allow).await.unwrap();
    let (status, polled) = sender
        .json(
            "GET",
            &format!("/api/aiden/v1/pairing/requests/{}", first.request_id),
            &[("aiden-pairing-secret", first.secret.as_str())],
            None,
        )
        .await;
    assert_eq!(status, 200);
    let grant = open_pairing_request_grant(
        &envelope_of(polled.get("envelope").unwrap()),
        &first.request_id,
        &first.keys,
        Some("https://aiden.tailnet.ts.net/api/aiden/v1"),
        Some(&pin),
    )
    .unwrap();
    assert_eq!(grant.ca_certificate_der_base64, None);
    app.cleanup().await;
}

/// The TS fixture's `hostRuns: {}`: a wired run seam that serves nothing.
struct UnusedHostRuns;

impl aiden_remote_host::ports::HostRunsPort for UnusedHostRuns {
    fn epoch(&self) -> String {
        "epoch-unused".to_owned()
    }
}

/// `{ summaries: [], botChatIds: new Set(), workspaces: [], bots }`. This host serves no Bot
/// routes (Bots are plan section 10 v0.5: "Bots, Bot routines, Bot computers"), so an approved
/// peer holds no `bot:read` and never reads Bot rows; the row that changes after the withdrawal
/// is a workspace row instead of TS's Bot row. What is asserted is the same: the retained peer
/// keeps receiving changes, the withdrawn one receives none and is closed.
struct RowsSource(Arc<Mutex<Vec<Value>>>);

impl aiden_remote_host::host_feed::HostFeedSource for RowsSource {
    fn read(&self) -> BoxFut<'_, aiden_remote_host::HostResult<aiden_remote_host::host_feed::HostFeedState>> {
        let workspaces = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(aiden_remote_host::host_feed::HostFeedState { workspaces, ..Default::default() }) })
    }
}

/// ts: withdrawing an approved pairing closes its host feed while another peer continues
#[tokio::test(flavor = "multi_thread")]
async fn withdrawing_an_approved_pairing_closes_its_host_feed_while_another_peer_continues() {
    let bots: Arc<Mutex<Vec<Value>>> = Arc::default();
    let feed =
        Arc::new(aiden_remote_host::host_feed::HostFeedService::new(aiden_remote_host::host_feed::HostFeedOptions {
            source: Arc::new(RowsSource(Arc::clone(&bots))),
            now: Arc::new(wall_ms),
            heartbeat_ms: None,
            drain_timeout_ms: None,
            debounce_ms: None,
            max_events: None,
            max_bytes: None,
            snapshot_chunk_bytes: None,
            epoch: None,
            attention_summary: None,
            live_runs: None,
        }));
    // `workspaceApi: () => ({ workspaces: {}, workspaceBrowser: {}, chats: {}, hostRuns: {}, hostFeed: feed })`.
    let crate::chats_fixture::Fixture { service: chat_service, streams, dir: _chats_dir, .. } =
        crate::chats_fixture::fixture(crate::chats_fixture::FixtureOptions::default());
    let chat_service = Arc::new(chat_service);
    let build = {
        Arc::new(move |_instance_id: String| {
            let chats = Arc::clone(&chat_service);
            let streams = streams.clone();
            Box::pin(
                async move { Ok(RemoteApi { chats: Some(chats), streams: Some(streams), ..RemoteApi::default() }) },
            ) as BoxFut<'static, Result<RemoteApi, String>>
        })
    };
    let revoked_feed = Arc::clone(&feed);
    let app = Fixture::new(FixtureOptions {
        pairing_requests: Some(true),
        workspace_api: Some(memoize_workspace_api(build)),
        revoke_hook: Some(Arc::new(move |device_id: &str| revoked_feed.revoke_device(device_id))),
        ..FixtureOptions::default()
    })
    .await;
    app.service.set_router_extensions(aiden_remote_server::router::RouterExtensions {
        host_feed_live: Some(Arc::clone(&feed)),
        host_runs: Some(Arc::new(UnusedHostRuns)),
        ..Default::default()
    });
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    let client = app.lan_client().await;
    let sender = Sender::Tls(&client);
    let port = u16::try_from(app.persisted_port()).unwrap();
    let identity = identity_for(&app).await;
    let endpoint = format!("https://aiden-test.local:{port}/api/aiden/v1");
    let mut paired = Vec::new();
    for name in ["First Mac", "Second Mac"] {
        let request = request_connection(&sender, name).await;
        app.service.respond_pairing_request(&request.request_id, PairingRequestDecision::Allow).await.unwrap();
        let (status, polled) = sender
            .json(
                "GET",
                &format!("/api/aiden/v1/pairing/requests/{}", request.request_id),
                &[("aiden-pairing-secret", request.secret.as_str())],
                None,
            )
            .await;
        assert_eq!(status, 200, "{polled:?}");
        let grant = open_pairing_request_grant(
            &envelope_of(polled.get("envelope").unwrap()),
            &request.request_id,
            &request.keys,
            Some(&endpoint),
            Some(&identity.server_spki_sha256),
        )
        .unwrap();
        paired.push((request, grant));
    }
    let (first_request, first_grant) = &paired[0];
    let (_, second_grant) = &paired[1];
    let revoked = client.open_sse("/api/aiden/v1/host/events", &first_grant.credential).await;
    let retained = client.open_sse("/api/aiden/v1/host/events", &second_grant.credential).await;
    assert_eq!(revoked.status, 200);
    assert_eq!(retained.status, 200);

    let (_, cancelled) = sender
        .json(
            "DELETE",
            &format!("/api/aiden/v1/pairing/requests/{}", first_request.request_id),
            &[("aiden-pairing-secret", first_request.secret.as_str())],
            None,
        )
        .await;
    assert_eq!(text(&cancelled, "state"), "cancelled");
    *bots.lock().unwrap() = vec![json!({"id": "bot-after-withdrawal", "name": "After withdrawal"})];
    feed.invalidate();
    feed.refresh().await.unwrap();
    within(async {
        while !retained.text().contains("bot-after-withdrawal") {
            assert!(!retained.is_closed(), "the other peer's feed stays open: {}", retained.text());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(!revoked.text().contains("bot-after-withdrawal"));
    within(async {
        while !revoked.is_closed() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let rejected = client.get("/api/aiden/v1/server", &first_grant.credential, &[]).await;
    assert_eq!(text(rejected.json().get("error").unwrap(), "code"), "credential_revoked");
    drop(revoked);
    drop(retained);
    feed.close();
    app.cleanup().await;
}

/// ts: Bot-only roots do not contribute to the phone-folder settings count
#[tokio::test]
async fn bot_only_roots_do_not_contribute_to_the_phone_folder_settings_count() {
    let app = Fixture::new(FixtureOptions {
        initial: Some(Arc::new(|state: &mut StateDocument| {
            state.approved_roots = vec![
                json!({
                    "id": "root_phone",
                    "label": "Phone",
                    "folderPath": "/test/phone",
                    "device": "1",
                    "inode": "2",
                    "policyRevision": "test",
                    "createdAt": 1,
                })
                .as_object()
                .unwrap()
                .clone(),
                json!({
                    "id": "root_bot",
                    "label": "Phone",
                    "folderPath": "/test/bot",
                    "device": "1",
                    "inode": "2",
                    "policyRevision": "test",
                    "createdAt": 1,
                    "botsOnly": true,
                })
                .as_object()
                .unwrap()
                .clone(),
            ];
        })),
        ..FixtureOptions::default()
    })
    .await;
    assert_eq!(app.service.status().await.unwrap().approved_root_count, 1);
    app.cleanup().await;
}
