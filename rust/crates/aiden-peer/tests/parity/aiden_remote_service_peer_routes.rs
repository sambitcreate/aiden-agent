//! port-of: main/services/aiden-remote-service.test.ts

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use aiden_peer::{
    LookupAddress, LookupOptions, PEER_WAKE_COALESCE_MS, PeerConnectionState, PeerHostManager, PeerHostManagerOptions,
    PeerHostRegistry, PeerHostRegistryOptions, PeerHostStorage, PeerManagerRegistry, PeerPlatform, PeerRouteKind,
    PeerRunTimers, PeerSupervisorState, PeerTransport, PeerTrust, StoredPeerHost,
};
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use aiden_remote_host::error::HostResult;
use aiden_remote_host::state::{
    BotsSupported, ConnectionMode, DeviceType, IssueDeviceInput, StateDependencies, StateRegistry, StateStorage,
    TailscaleOwnership, create_default_state,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::access::{
    BonjourFailure, BonjourInput, BonjourPublisher, RemoteAccessOptions, RemoteAccessService, RouteAssessment,
    RouteInspection, ServedIdentity, TailscalePort, TailscaleStatus,
};
use aiden_remote_server::router::RequestLog;
use aiden_remote_server::server::BindMode;
use aiden_remote_server::sse::SseTiming;
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity, parse_certificate_pem};
use async_trait::async_trait;
use base64::Engine as _;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::watch;

struct MemStateStorage(Mutex<Value>);
impl StateStorage for MemStateStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        let v = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(v) })
    }
    fn save(&self, value: Value) -> BoxFut<'_, HostResult<()>> {
        *self.0.lock().unwrap() = value;
        Box::pin(async { Ok(()) })
    }
}

struct ClockStateDeps(Arc<AtomicI64>);
impl StateDependencies for ClockStateDeps {
    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        let mut buf = vec![0u8; size];
        OsRandom.fill(&mut buf).unwrap();
        Ok(buf)
    }
    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            aiden_remote_crypto::derive_credential_digest(&credential, &salt)
                .map(|d| d.to_vec())
                .map_err(|e| aiden_remote_host::error::HostError::msg(e.to_string()))
        })
    }
}

struct NoopBonjour;
impl BonjourPublisher for NoopBonjour {
    fn start(&self, _input: BonjourInput, _on_failure: BonjourFailure) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn stop(&self) {}
}

struct StalledTailscale {
    inspection_calls: AtomicUsize,
    hold: watch::Receiver<bool>,
    stall_inspection: bool,
}

impl TailscalePort for StalledTailscale {
    fn status(&self) -> BoxFut<'_, Result<TailscaleStatus, String>> {
        Box::pin(async {
            Ok(TailscaleStatus {
                installed: true,
                dns_name: Some("aiden.tailnet.ts.net".to_owned()),
                https_available: Some(true),
                ..TailscaleStatus::default()
            })
        })
    }

    fn inspect_route(
        &self,
        _target: String,
        _ownership: Option<TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<RouteInspection, String>>> {
        let mut hold = self.hold.clone();
        let stall = self.stall_inspection;
        Some(Box::pin(async move {
            self.inspection_calls.fetch_add(1, Ordering::SeqCst);
            if stall {
                drop(hold.wait_for(|&held| !held).await);
            }
            Ok(RouteInspection {
                connection_status: TailscaleStatus {
                    installed: true,
                    dns_name: Some("aiden.tailnet.ts.net".to_owned()),
                    https_available: Some(true),
                    ..TailscaleStatus::default()
                },
                assessment: RouteAssessment { state: "owned".to_owned(), error_code: None },
            })
        }))
    }

    fn connect(
        &self,
        target: String,
        _ownership: Option<TailscaleOwnership>,
    ) -> BoxFut<'_, Result<TailscaleOwnership, String>> {
        Box::pin(async move { Ok(TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target }) })
    }

    fn disconnect(&self, _target: String, _ownership: TailscaleOwnership) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

struct MemStorage(Mutex<Vec<StoredPeerHost>>);
#[async_trait]
impl PeerHostStorage for MemStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.0.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }
    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = hosts;
        Ok(())
    }
}

struct CapturingTimers {
    wake: Mutex<Option<Box<dyn FnOnce() + Send + 'static>>>,
    discover: Mutex<Option<Box<dyn FnOnce() + Send + 'static>>>,
    next_id: AtomicUsize,
}

impl CapturingTimers {
    fn new() -> Arc<Self> {
        Arc::new(Self { wake: Mutex::new(None), discover: Mutex::new(None), next_id: AtomicUsize::new(1) })
    }
    fn fire_wake(&self) {
        if let Some(cb) = self.wake.lock().unwrap().take() {
            cb();
        }
    }
    fn fire_discover(&self) {
        if let Some(cb) = self.discover.lock().unwrap().take() {
            cb();
        }
    }
}

impl PeerRunTimers for CapturingTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) as u64;
        if ms == PEER_WAKE_COALESCE_MS {
            *self.wake.lock().unwrap() = Some(callback);
        } else if ms == 25_000 {
            *self.discover.lock().unwrap() = Some(callback);
        }
        id
    }
    fn clear(&self, _handle: u64) {}
}

struct ProbedRegistry {
    inner: Arc<PeerHostRegistry>,
    probed: Arc<AtomicBool>,
}

#[async_trait]
impl PeerManagerRegistry for ProbedRegistry {
    async fn list(&self) -> Result<Vec<aiden_peer::PeerHostView>, aiden_peer::PeerRegistryError> {
        self.inner.list().await
    }
    async fn connect(
        &self,
        id: &str,
        signal: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<aiden_peer::PeerHostView, aiden_peer::PeerRegistryError> {
        self.inner.connect(id, signal).await
    }
    fn has_probe(&self) -> bool {
        true
    }
    async fn probe(
        &self,
        id: &str,
        signal: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<(), aiden_peer::PeerRegistryError> {
        self.inner.probe(id, signal).await?;
        self.probed.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn has_prefer_reachable_route(&self) -> bool {
        true
    }
    async fn prefer_reachable_route(&self, id: &str, signal: Option<tokio_util::sync::CancellationToken>) -> bool {
        self.inner.prefer_reachable_route(id, signal).await
    }
    async fn request(
        &self,
        id: &str,
        input: aiden_peer::PeerRequest,
        on_frame: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
        options: aiden_peer::PeerRegistryRequestOptions,
    ) -> Result<aiden_peer::PeerRegistryResponse, aiden_peer::PeerRegistryError> {
        self.inner.request(id, input, on_frame, options).await
    }
    async fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), aiden_peer::PeerRegistryError> {
        self.inner.set_enabled(id, enabled).await
    }
    async fn remove(&self, id: &str) -> Result<(), aiden_peer::PeerRegistryError> {
        self.inner.remove(id).await
    }
    fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> u64 {
        self.inner.on_changed(listener)
    }
    fn off_changed(&self, listener_id: u64) {
        self.inner.off_changed(listener_id);
    }
    fn attach_connection_state(&self, state: Arc<dyn Fn(&str) -> Option<PeerConnectionState> + Send + Sync>) {
        self.inner.attach_connection_state(state);
    }
}

async fn plain_get_json(port: u16, path: &str, credential: &str) -> (u16, Value) {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {credential}\r\nAiden-Protocol-Version: 1\r\nConnection: close\r\n\r\n"
    );
    tcp.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    tcp.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8(buf).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, aiden_json::parse(body).unwrap())
}

async fn until(mut check: impl FnMut() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(check(), "timed out waiting for condition");
}

/// ts: identity reads and healthy LAN wake do not await optional Tailscale ${stalledStage}
#[tokio::test]
async fn identity_reads_and_healthy_lan_wake_do_not_await_optional_tailscale() {
    for stalled_stage in ["inspection", "pin"] {
        let dir = tempfile::tempdir().unwrap();
        let now_ms = Arc::new(AtomicI64::new(super::support::now_ms()));
        let (hold_tx, hold_rx) = watch::channel(true);
        let pin_reads = Arc::new(AtomicUsize::new(0));

        // Pick a free even port pair outside macOS ephemeral ports (49152..65535)
        // so parallel tests binding :0 never race our LAN + companion pair.
        static NEXT_PORT: AtomicU16 = AtomicU16::new(43_200);
        let (lan_port, companion_port) = loop {
            let p = NEXT_PORT.fetch_add(2, Ordering::SeqCst);
            if p >= 48_900 {
                NEXT_PORT.store(43_200, Ordering::SeqCst);
                continue;
            }
            if let Ok(l1) = std::net::TcpListener::bind(("127.0.0.1", p)) {
                if let Ok(l2) = std::net::TcpListener::bind(("127.0.0.1", p + 1)) {
                    drop(l2);
                    drop(l1);
                    break (p, p + 1);
                }
                drop(l1);
            }
        };

        let mut initial_doc =
            create_default_state(&mut |size| vec![7; size], Some("Aiden Test"), Some(u32::from(lan_port))).unwrap();
        initial_doc.connection_mode = ConnectionMode::Both;
        initial_doc.lan_port = u32::from(lan_port);
        initial_doc.lan_port_committed = false;
        initial_doc.tailscale_ownership = Some(TailscaleOwnership {
            path: "/api/aiden/v1".to_owned(),
            target: format!("http://127.0.0.1:{companion_port}/api/aiden/v1"),
        });
        let storage = Arc::new(MemStateStorage(Mutex::new(initial_doc.to_value())));
        let state = Arc::new(StateRegistry::new(
            storage,
            Arc::new(ClockStateDeps(Arc::clone(&now_ms))),
            Arc::new(BotsSupported),
        ));

        let identity_dir = dir.path().join("identity");
        let tls_identity = load_or_create_tls_identity(&TlsIdentityOptions::new(
            &identity_dir,
            &["aiden-test".to_owned(), "aiden-test.local".to_owned()],
            now_ms.load(Ordering::SeqCst),
        ))
        .unwrap();
        let ca_der = parse_certificate_pem(&tls_identity.ca_certificate, "ca").unwrap().der;
        let ca_b64 = base64::engine::general_purpose::STANDARD.encode(&ca_der);
        let served = ServedIdentity {
            server_config: aiden_remote_tls::server_config(&tls_identity).unwrap(),
            server_spki_sha256: tls_identity.server_spki_sha256.clone(),
            ca_certificate_der_base64: ca_b64.clone(),
        };

        let tailscale = Arc::new(StalledTailscale {
            inspection_calls: AtomicUsize::new(0),
            hold: hold_rx.clone(),
            stall_inspection: stalled_stage == "inspection",
        });

        let hold_p = hold_rx.clone();
        let pin_reads_p = Arc::clone(&pin_reads);
        let stall_pin = stalled_stage == "pin";
        let now_opt = Arc::clone(&now_ms);
        let served_c = served.clone();
        let opts = RemoteAccessOptions {
            state: Arc::clone(&state),
            hostname: "aiden-test".to_owned(),
            app_version: "0.66.0".to_owned(),
            platform: Some("mac".to_owned()),
            host_platform: "darwin",
            host_kind: "desktop",
            lan_bind: BindMode::Loopback,
            load_identity: Arc::new(move || {
                let s = served_c.clone();
                Box::pin(async move { Ok(s) })
            }),
            tailscale: Arc::clone(&tailscale) as Arc<dyn TailscalePort>,
            bonjour: Arc::new(NoopBonjour),
            resolve_endpoint_pin: Some(Arc::new(move |_host, _port| {
                let mut hold = hold_p.clone();
                let reads = Arc::clone(&pin_reads_p);
                Box::pin(async move {
                    reads.fetch_add(1, Ordering::SeqCst);
                    if stall_pin {
                        drop(hold.wait_for(|&held| !held).await);
                    }
                    Ok(format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([4u8; 32])))
                })
            })),
            workspace_api: None,
            port_candidates: Some(Arc::new(move |_| {
                let mut out = vec![u32::from(lan_port)];
                for _ in 0..16 {
                    if let Ok(l) = std::net::TcpListener::bind(("0.0.0.0", 0)) {
                        let p = l.local_addr().unwrap().port();
                        if p % 2 == 0 && p < 65_530 {
                            out.push(u32::from(p));
                        }
                    }
                }
                out
            })),
            after_listener_bound: None,
            now: Arc::new(move || now_opt.load(Ordering::SeqCst)),
            random: Arc::new(OsRandom),
            log: Arc::new(|_: &RequestLog| {}),
            sse: SseTiming::default(),
        };
        let service = RemoteAccessService::new(opts);
        // Rust-only (Review-peers 4): the LAN route carries TS `peerLanInterfaceAddresses(os.networkInterfaces())`.
        service.with_lan_interface_addresses(Arc::new(|| {
            let entry = |address: &str, internal: bool, family: &str| aiden_peer::NetworkInterfaceAddress {
                address: address.to_owned(),
                internal,
                family: family.to_owned(),
            };
            vec![
                ("lo0".to_owned(), vec![entry("127.0.0.1", true, "IPv4")]),
                ("en0".to_owned(), vec![entry("fe80::1", false, "IPv6"), entry("192.168.1.20", false, "IPv4")]),
                ("utun3".to_owned(), vec![entry("10.8.0.2", false, "IPv4")]),
                ("en1".to_owned(), vec![entry("203.0.113.9", false, "IPv4"), entry("10.0.0.7", false, "IPv4")]),
            ]
        }));
        service.initialize().await.unwrap();
        service.set_enabled(true).await.unwrap();
        let snapshot_after_enable = state.snapshot().await.unwrap();
        let bound_lan_port = snapshot_after_enable.lan_port;
        let instance_id = snapshot_after_enable.instance_id;

        let issued = state
            .issue_device(IssueDeviceInput {
                name: "Viewer".to_owned(),
                device_type: Some(DeviceType::Mac),
                client_version: "1".to_owned(),
                capabilities: None,
                accepts_bot_capabilities: false,
                accepts_progress_capabilities: false,
                authorize_commit: None,
            })
            .await
            .unwrap();

        let trust = PeerTrust {
            endpoint: format!("https://aiden-test.local:{bound_lan_port}/api/aiden/v1"),
            server_spki_sha256: tls_identity.server_spki_sha256.clone(),
            ca_certificate_der_base64: Some(ca_b64.clone()),
        };
        let lan_transport = PeerTransport::with_lookup(
            trust.clone(),
            Arc::new(|_: &str, _: LookupOptions| {
                Ok(vec![LookupAddress { address: "127.0.0.1".to_owned(), family: 4 }])
            }),
        )
        .unwrap();

        let first = tokio::time::timeout(
            Duration::from_secs(2),
            lan_transport.json(aiden_peer::PeerRequest {
                path: "/server".to_owned(),
                credential: Some(issued.credential.clone()),
                ..Default::default()
            }),
        )
        .await
        .expect("LAN identity read must not await stalled Tailscale")
        .unwrap();
        assert_eq!(first.get("instanceId").and_then(Value::as_str), Some(instance_id.as_str()));
        let first_routes = first.get("peerRoutes").and_then(Value::as_array).unwrap();
        assert_eq!(first_routes.len(), 1);
        assert!(first_routes[0].get("endpoint").and_then(Value::as_str).unwrap().contains("aiden-test.local"));
        assert_eq!(
            first_routes[0].get("addresses"),
            Some(&aiden_json::json!(["192.168.1.20", "10.0.0.7"])),
            "the LAN route advertises the host's private IPv4 interface addresses",
        );

        let (status, through_tailnet) = tokio::time::timeout(
            Duration::from_secs(2),
            plain_get_json(companion_port, "/api/aiden/v1/server", &issued.credential),
        )
        .await
        .expect("companion Serve listener must stay responsive");
        assert_eq!(status, 200);
        assert_eq!(through_tailnet.get("peerRoutes").and_then(Value::as_array).unwrap().len(), 1);
        until(|| tailscale.inspection_calls.load(Ordering::SeqCst) == 1).await;
        assert_eq!(tailscale.inspection_calls.load(Ordering::SeqCst), 1);

        let stored = StoredPeerHost {
            id: instance_id.clone(),
            name: "Host".to_owned(),
            enabled: true,
            device_id: issued.device.id.clone(),
            credential: issued.credential.clone(),
            capabilities: issued.device.capabilities.iter().map(|c| c.as_str().to_owned()).collect(),
            features: Vec::new(),
            endpoint: trust.endpoint.clone(),
            server_spki_sha256: trust.server_spki_sha256.clone(),
            ca_certificate_der_base64: trust.ca_certificate_der_base64.clone(),
            routes: None,
            suppressed_routes: None,
        };
        let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
            storage: Arc::new(MemStorage(Mutex::new(vec![stored]))),
            local_instance_id: Arc::new(|| Box::pin(async { Ok("viewer".to_owned()) })),
            client_version: "1".to_owned(),
            device_name: "Viewer".to_owned(),
            platform: PeerPlatform::Mac,
            now: None,
            client: Some(Arc::new(|t: &PeerTrust| {
                Arc::new(
                    PeerTransport::with_lookup(
                        t.clone(),
                        Arc::new(|_: &str, _: LookupOptions| {
                            Ok(vec![LookupAddress { address: "127.0.0.1".to_owned(), family: 4 }])
                        }),
                    )
                    .unwrap(),
                )
            })),
            bootstrap: None,
            lan_addresses: None,
            changed: None,
            repinned: None,
            on_analytics: None,
        }));
        let probed = Arc::new(AtomicBool::new(false));
        let wrapped = Arc::new(ProbedRegistry { inner: Arc::clone(&registry), probed: Arc::clone(&probed) });
        let timers = CapturingTimers::new();
        let manager = PeerHostManager::new(PeerHostManagerOptions {
            registry: wrapped as Arc<dyn PeerManagerRegistry>,
            broadcast: Arc::new(|_, _| {}),
            now: None,
            random: None,
            timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
        });
        manager.when_ready().await;
        until(|| manager.statuses().first().is_some_and(|s| matches!(s.state, PeerSupervisorState::Connected { .. })))
            .await;
        let generation = manager.statuses()[0].generation;
        manager.wake();
        timers.fire_wake();
        until(|| probed.load(Ordering::SeqCst)).await;
        assert!(matches!(manager.statuses()[0].state, PeerSupervisorState::Connected { .. }));
        assert_eq!(manager.statuses()[0].generation, generation);
        assert_eq!(tailscale.inspection_calls.load(Ordering::SeqCst), 1);

        // Release stalled Tailscale stage -> alternate route is learned cleanly.
        let _ignored = hold_tx.send(false);
        until(|| pin_reads.load(Ordering::SeqCst) == 1).await;
        let mut learned_routes = Vec::new();
        for _ in 0..200 {
            let body = lan_transport
                .json(aiden_peer::PeerRequest {
                    path: "/server".to_owned(),
                    credential: Some(issued.credential.clone()),
                    ..Default::default()
                })
                .await
                .unwrap();
            learned_routes = body.get("peerRoutes").and_then(Value::as_array).cloned().unwrap_or_default();
            if learned_routes.len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(learned_routes.len(), 2);
        assert!(learned_routes[1].get("endpoint").and_then(Value::as_str).unwrap().contains("aiden.tailnet.ts.net"));

        if stalled_stage == "inspection" {
            let _ignored = hold_tx.send(true);
            now_ms.fetch_add(30_001, Ordering::SeqCst);
            let expired = tokio::time::timeout(
                Duration::from_secs(2),
                lan_transport.json(aiden_peer::PeerRequest {
                    path: "/server".to_owned(),
                    credential: Some(issued.credential.clone()),
                    ..Default::default()
                }),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(expired.get("peerRoutes").and_then(Value::as_array).unwrap().len(), 2);
            until(|| tailscale.inspection_calls.load(Ordering::SeqCst) == 2).await;
        }

        timers.fire_discover();
        for _ in 0..200 {
            let list = registry.list().await.unwrap();
            if list[0].routes.as_ref().is_some_and(|rs| rs.iter().any(|r| r.kind == PeerRouteKind::Tailscale)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            registry.list().await.unwrap()[0]
                .routes
                .as_ref()
                .unwrap()
                .iter()
                .any(|r| r.kind == PeerRouteKind::Tailscale)
        );
        assert_eq!(manager.statuses()[0].generation, generation);

        // Clearing Tailscale ownership invalidates the retained alternate immediately.
        state.set_tailscale_ownership(None).await.unwrap();
        let after_clear = lan_transport
            .json(aiden_peer::PeerRequest {
                path: "/server".to_owned(),
                credential: Some(issued.credential.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(after_clear.get("peerRoutes").and_then(Value::as_array).unwrap().len(), 1);
        let _ignored = hold_tx.send(false);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let still_one = lan_transport
            .json(aiden_peer::PeerRequest {
                path: "/server".to_owned(),
                credential: Some(issued.credential.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(still_one.get("peerRoutes").and_then(Value::as_array).unwrap().len(), 1);

        manager.close();
        registry.close();
        service.set_enabled(false).await.unwrap();
    }
}
