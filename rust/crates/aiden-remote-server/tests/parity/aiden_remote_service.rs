//! port-of: main/services/aiden-remote-service.test.ts
//!
//! The service cases the v0.1 host serves: the LAN HTTPS listener (real TLS from a temp
//! identity), its IPv4 fallback, pairing windows and the device registry over HTTP. Bonjour,
//! Tailscale, guided setup, connection requests and endpoint repair are later milestones.

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::pairing::{PairingDependencies, PairingService, PairingTransport};
use aiden_remote_host::state::StateRegistry;
use aiden_remote_server::router::{RequestLog, Router, RouterDeps};
use aiden_remote_server::server::{BindMode, BindRefusal, ListenerOptions, RunningServer, bind, serve};
use aiden_remote_server::sse::SseTiming;
use aiden_remote_tls::{TlsIdentity, TlsIdentityOptions, load_or_create_tls_identity};
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use crate::client::Client;
use crate::support::{CountingRandom, memory_registry, text};

/// The TS service fixture: registry, pairing, router and a TLS identity in a temp profile.
pub struct Service {
    pub registry: Arc<StateRegistry>,
    pub pairing: Arc<PairingService>,
    pub router: Arc<Router>,
    pub tls: TlsIdentity,
    pub now: Arc<AtomicI64>,
    pub _dir: tempfile::TempDir,
}

/// Wall-clock milliseconds for certificate validity (TLS handshakes check real time).
pub fn wall_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

impl Service {
    /// A service with no chat surface (the TS fixture's "no workspace API").
    pub async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(wall_ms()));
        let registry = memory_registry(now.clone());
        let instance = registry.snapshot().await.unwrap().instance_id;
        let now_fn = {
            let now = now.clone();
            Arc::new(move || now.load(Ordering::SeqCst)) as Arc<dyn Fn() -> i64 + Send + Sync>
        };
        let random: Arc<dyn RandomSource> = Arc::new(CountingRandom::default());
        let pairing = Arc::new(PairingService::new(
            &instance,
            registry.clone(),
            PairingDependencies { now: now_fn.clone(), random: random.clone() },
            aiden_remote_server::devices::pairing_hooks(
                aiden_remote_server::devices::HostSupport::default(),
                Arc::new(|| "Studio Mac".to_owned()),
            ),
        ));
        let hostnames = vec!["aiden-test".to_owned()];
        let tls = load_or_create_tls_identity(&TlsIdentityOptions::new(
            &dir.path().join("aiden-remote-identity"),
            &hostnames,
            now.load(Ordering::SeqCst),
        ))
        .unwrap();
        let router = Arc::new(Router::new(RouterDeps {
            instance_id: instance,
            display_name: Arc::new(|| "Studio Mac".to_owned()),
            app_version: "0.30.0".to_owned(),
            platform: Some("mac".to_owned()),
            host_platform: "darwin",
            host_kind: "desktop",
            connection_mode: Arc::new(|| "lan".to_owned()),
            devices: registry.clone(),
            pairing: Some(pairing.clone()),
            chats: None,
            streams: None,
            workspaces: None,
            models: None,
            usage: None,
            now: now_fn,
            random,
            log: Arc::new(|_: &RequestLog| {}),
            sse: SseTiming::default(),
            shutdown: CancellationToken::new(),
        }));
        Self { registry, pairing, router, tls, now, _dir: dir }
    }

    /// `setEnabled(true)` on loopback.
    pub async fn listen(&self, bind_mode: BindMode) -> RunningServer {
        self.listen_with(bind_mode, 0, None).await.unwrap()
    }

    /// `listen` on `port` with a bind seam that may refuse an address.
    pub async fn listen_with(
        &self,
        bind_mode: BindMode,
        port: u16,
        bind_refusal: Option<BindRefusal>,
    ) -> std::io::Result<RunningServer> {
        let mut options = ListenerOptions::new(port, aiden_remote_tls::server_config(&self.tls).unwrap());
        options.bind = bind_mode;
        options.bind_refusal = bind_refusal;
        let listener = bind(&options).await?;
        Ok(serve(self.router.clone(), listener, &options).unwrap())
    }

    /// A client that trusts this identity's CA, aimed at the listener.
    pub fn client(&self, running: &RunningServer) -> Client {
        let addr = std::net::SocketAddr::new(IpAddr::from([127, 0, 0, 1]), running.local_addr.port());
        Client::new(&self.tls.ca_certificate, addr)
    }

    /// `beginPairing("lan")`.
    pub fn begin(&self, port: u16) -> aiden_remote_host::pairing::DesktopPairing {
        self.pairing
            .begin(
                &format!("https://aiden-test.local:{port}/api/aiden/v1"),
                &self.tls.server_spki_sha256,
                PairingTransport::Lan,
            )
            .unwrap()
    }

    /// `pairingQrPayload(bootstrap, "lan")`.
    pub fn qr_payload(&self, bootstrap: &Value) -> Value {
        let body: String = self.tls.ca_certificate.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
        json!({
            "kind": "aiden-pairing-v1",
            "bootstrap": bootstrap.clone(),
            "trust": {"mode": "private-ca", "caCertificateDerBase64": body.as_str()},
        })
    }
}

/// `POST /pairing/exchange` for a fresh window.
pub async fn pair(service: &Service, client: &Client, port: u16, name: &str, extra: &[(&str, Value)]) -> Value {
    let pairing = service.begin(port);
    let mut body = json!({
        "secret": text(&pairing.bootstrap, "secret").as_str(),
        "deviceName": name,
        "deviceType": "iphone",
        "clientVersion": "1.0",
    });
    for (key, value) in extra {
        body.as_object_mut().unwrap().insert(*key, value.clone());
    }
    let text = aiden_json::to_string(&body);
    let response = client
        .send("POST", "/api/aiden/v1/pairing/exchange", &[("content-type", "application/json")], Some(text.as_bytes()))
        .await;
    assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
    response.json()
}

/// ts: explicit enable serves authenticated API shell over LAN HTTPS and stops cleanly
#[tokio::test]
async fn explicit_enable_serves_authenticated_api_shell_over_lan_https_and_stops_cleanly() {
    let service = Service::new().await;
    let running = service.listen(BindMode::Loopback).await;
    let client = service.client(&running);
    let health = client.send("GET", "/api/aiden/v1/health", &[], None).await;
    assert_eq!(health.status, 200);
    assert_eq!(health.json(), json!({"ok": true, "protocolVersion": 1}));
    let unauthenticated = client.send("GET", "/api/aiden/v1/server", &[("aiden-protocol-version", "1")], None).await;
    assert_eq!(unauthenticated.status, 401);

    let addr = running.local_addr;
    running.stop(Duration::from_secs(1)).await;
    let refused = tokio::net::TcpStream::connect(addr).await;
    assert!(refused.is_err(), "the listener is closed after stop");
}

/// ts: a host without IPv6 serves LAN on the IPv4 wildcard
#[tokio::test]
async fn a_host_without_ipv6_serves_lan_on_the_ipv4_wildcard() {
    // A kernel without IPv6 refuses the "::" socket (EAFNOSUPPORT); one with IPv6 turned off
    // by sysctl refuses the bind (EADDRNOTAVAIL).
    let eafnosupport = if cfg!(target_os = "linux") { 97 } else { 47 };
    let refusals = [
        ("EAFNOSUPPORT", std::io::Error::from_raw_os_error(eafnosupport).kind(), Some(eafnosupport)),
        ("EADDRNOTAVAIL", std::io::ErrorKind::AddrNotAvailable, None),
    ];
    for (code, kind, raw) in refusals {
        let service = Service::new().await;
        let port = free_port();
        let hosts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = hosts.clone();
        let refusal: BindRefusal = Arc::new(move |addr: std::net::SocketAddr| {
            seen.lock().unwrap().push(addr.ip());
            addr.is_ipv6().then(|| raw.map_or_else(|| kind.into(), std::io::Error::from_raw_os_error))
        });
        let running = service.listen_with(BindMode::Wildcard, port, Some(refusal)).await.unwrap();
        // The port probe binds IPv4 loopback first; the listener tries "::" and then falls back.
        let lan: Vec<IpAddr> = hosts.lock().unwrap().iter().copied().filter(|ip| !ip.is_loopback()).collect();
        assert_eq!(lan, [IpAddr::from([0u16; 8]), IpAddr::from([0, 0, 0, 0])], "{code}");
        assert_eq!(running.local_addr, std::net::SocketAddr::from(([0, 0, 0, 0], port)), "{code} keeps the port");
        let health = service.client(&running).send("GET", "/api/aiden/v1/health", &[], None).await;
        assert_eq!(health.status, 200, "{code}");
        assert_eq!(health.json(), json!({"ok": true, "protocolVersion": 1}), "{code}");
        running.stop(Duration::from_secs(1)).await;
    }
}

/// rust-only: any other "::" failure is returned instead of hiding behind IPv4.
#[tokio::test]
async fn a_dual_stack_bind_failure_other_than_missing_ipv6_is_returned() {
    let service = Service::new().await;
    let refusal: BindRefusal =
        Arc::new(|addr: std::net::SocketAddr| addr.is_ipv6().then(|| std::io::ErrorKind::PermissionDenied.into()));
    let error = service.listen_with(BindMode::Wildcard, free_port(), Some(refusal)).await.err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// ts: pairing windows expose no secret until a local desktop action begins one
#[tokio::test]
async fn pairing_windows_expose_no_secret_until_a_local_desktop_action_begins_one() {
    let service = Service::new().await;
    let running = service.listen(BindMode::Loopback).await;
    let client = service.client(&running);
    let port = running.local_addr.port();
    assert!(service.pairing.status().is_none());
    let closed = client
        .send("POST", "/api/aiden/v1/pairing/manual-bootstrap", &[("content-type", "application/json")], Some(b"{}"))
        .await;
    assert_ne!(closed.status, 200);

    let pairing = service.begin(port);
    let bootstrap = &pairing.bootstrap;
    assert_eq!(text(bootstrap, "endpoint"), format!("https://aiden-test.local:{port}/api/aiden/v1"));
    let secret = text(bootstrap, "secret");
    assert_eq!(secret.len(), 43);
    assert!(secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    let pin = text(bootstrap, "serverSpkiSha256");
    assert!(pin.starts_with("sha256/") && pin.ends_with('=') && pin.len() == "sha256/".len() + 44, "{pin}");
    let qr = service.qr_payload(bootstrap);
    assert_eq!(text(&qr, "kind"), "aiden-pairing-v1");
    assert_eq!(text(qr.get("bootstrap").unwrap(), "secret"), secret);
    assert_eq!(text(qr.get("trust").unwrap(), "mode"), "private-ca");
    let der = base64::engine::general_purpose::STANDARD
        .decode(text(qr.get("trust").unwrap(), "caCertificateDerBase64"))
        .unwrap();
    assert!(der.len() > 100);
    let status = format!("{:?}", service.pairing.status());
    assert!(!status.contains(&secret));
    running.stop(Duration::from_secs(1)).await;
}

/// ts: two paired devices authenticate independently and revoking one leaves the other active
#[tokio::test]
async fn two_paired_devices_authenticate_independently_and_revoking_one_leaves_the_other_active() {
    let service = Service::new().await;
    let running = service.listen(BindMode::Loopback).await;
    let client = service.client(&running);
    let port = running.local_addr.port();
    let first = pair(&service, &client, port, "Personal iPhone", &[]).await;
    let second = pair(&service, &client, port, "Travel iPhone", &[]).await;
    assert_ne!(text(&first, "deviceId"), text(&second, "deviceId"));
    assert_ne!(text(&first, "credential"), text(&second, "credential"));

    let instance = service.registry.snapshot().await.unwrap().instance_id;
    let (first_credential, second_credential) = (text(&first, "credential"), text(&second, "credential"));
    let (a, b) = tokio::join!(
        client.get("/api/aiden/v1/server", &first_credential, &[]),
        client.get("/api/aiden/v1/server", &second_credential, &[]),
    );
    assert_eq!((a.status, b.status), (200, 200));
    assert_eq!(text(&a.json(), "instanceId"), instance);
    assert_eq!(text(&b.json(), "instanceId"), instance);

    assert!(service.registry.revoke_device(&text(&first, "deviceId")).await.unwrap());
    let revoked = client.get("/api/aiden/v1/server", &text(&first, "credential"), &[]).await;
    let unaffected = client.get("/api/aiden/v1/server", &text(&second, "credential"), &[]).await;
    assert_eq!(revoked.status, 403);
    assert_eq!(text(revoked.json().get("error").unwrap(), "code"), "credential_revoked");
    assert_eq!(unaffected.status, 200);
    assert_eq!(text(&unaffected.json(), "instanceId"), instance);
    running.stop(Duration::from_secs(1)).await;
}

/// ts: a paired device is never granted a capability the host's /server does not offer
#[tokio::test]
async fn a_paired_device_is_never_granted_a_capability_the_host_s_server_does_not_offer() {
    let service = Service::new().await;
    let running = service.listen(BindMode::Loopback).await;
    let client = service.client(&running);
    let paired = pair(
        &service,
        &client,
        running.local_addr.port(),
        "Phone",
        &[("acceptsProgressCapabilities", Value::Bool(true))],
    )
    .await;
    let server = client.get("/api/aiden/v1/server", &text(&paired, "credential"), &[]).await;
    assert_eq!(server.status, 200);
    let server = server.json();
    let strings = |value: Option<&Value>| -> Vec<String> {
        let mut out: Vec<String> = value
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        out.sort();
        out
    };
    let granted = strings(paired.get("capabilities"));
    let offered = strings(server.get("serverCapabilities"));
    let missing: Vec<&String> = granted.iter().filter(|c| !offered.contains(c)).collect();
    assert!(missing.is_empty(), "granted but not offered: {missing:?}");
    assert_eq!(strings(server.get("capabilities")), granted);
    running.stop(Duration::from_secs(1)).await;
}

/// ts: revoked devices can re-pair through a fresh local window without reviving the old credential
#[tokio::test]
async fn revoked_devices_can_re_pair_through_a_fresh_local_window_without_reviving_the_old_credential() {
    let service = Service::new().await;
    let running = service.listen(BindMode::Loopback).await;
    let client = service.client(&running);
    let port = running.local_addr.port();
    let first_window = service.begin(port);
    let first_secret = text(&first_window.bootstrap, "secret");
    let exchange = |secret: &str| {
        aiden_json::to_string(&json!({
            "secret": secret,
            "deviceName": "Physical iPhone",
            "deviceType": "iphone",
            "clientVersion": "1.0",
        }))
    };
    let headers = [("content-type", "application/json")];
    let first =
        client.send("POST", "/api/aiden/v1/pairing/exchange", &headers, Some(exchange(&first_secret).as_bytes())).await;
    assert_eq!(first.status, 200);
    let first = first.json();
    let first_credential = text(&first, "credential");
    assert_eq!(first_credential.len(), 43);
    assert!(first_credential.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    assert!(service.registry.revoke_device(&text(&first, "deviceId")).await.unwrap());

    let repair_window = service.begin(port);
    let repair_secret = text(&repair_window.bootstrap, "secret");
    assert_ne!(repair_secret, first_secret);
    let repaired = client
        .send("POST", "/api/aiden/v1/pairing/exchange", &headers, Some(exchange(&repair_secret).as_bytes()))
        .await;
    assert_eq!(repaired.status, 200);
    let repaired = repaired.json();
    assert_ne!(text(&repaired, "deviceId"), text(&first, "deviceId"));
    assert_ne!(text(&repaired, "credential"), first_credential);

    let old = client.get("/api/aiden/v1/server", &first_credential, &[]).await;
    assert_eq!(old.status, 403);
    assert_eq!(text(old.json().get("error").unwrap(), "code"), "credential_revoked");
    let replacement = client.get("/api/aiden/v1/server", &text(&repaired, "credential"), &[]).await;
    assert_eq!(replacement.status, 200);
    let document = service.registry.snapshot().await.unwrap();
    assert_eq!(text(&replacement.json(), "instanceId"), document.instance_id);

    let serialized = aiden_json::to_string(&document.to_value());
    assert!(!serialized.contains(&first_credential), "the old credential is never persisted");
    assert!(!serialized.contains(&text(&repaired, "credential")), "the new credential is never persisted");
    running.stop(Duration::from_secs(1)).await;
}
