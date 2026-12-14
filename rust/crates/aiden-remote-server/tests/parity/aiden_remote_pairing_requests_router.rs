//! port-of: main/services/aiden-remote-pairing-requests-router.test.ts
//!
//! All 8 HTTP pairing-request router tests over a live loopback listener (`server::serve` with
//! `plaintext: true`, matching the TS `createServer(handler)` fixture).

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_crypto::{
    MatchCodeInput, OsRandom, PairingRequestEnvelope, RandomSource, pairing_request_commitment,
    pairing_request_match_code,
};
use aiden_remote_host::pairing::{PairingDependencies, PairingService};
use aiden_remote_host::pairing_requests::{
    PairingAdmissionWindow, PairingRequestDecision, PairingRequestDependencies, PairingRequestService,
    PairingRequestTransport, PairingRequestTransportIdentity, PairingRequestTrust, generate_requester_key_pair,
    open_pairing_request_grant,
};
use aiden_remote_host::state::StateRegistry;
use aiden_remote_server::devices::{HostSupport, pairing_hooks};
use aiden_remote_server::router::{RequestLog, Router, RouterDeps, RouterExtensions};
use aiden_remote_server::server::{BindMode, ListenerOptions, RunningServer, TlsConfigCell, bind, serve};
use aiden_remote_server::sse::SseTiming;
use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::support::memory_registry;

const LAN_ENDPOINT: &str = "https://studio.local:47123/api/aiden/v1";
const TAILSCALE_ENDPOINT: &str = "https://studio.example-tailnet.ts.net/api/aiden/v1";

fn spki() -> String {
    format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([5u8; 32]))
}

fn now_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

fn dummy_tls() -> Arc<rustls::ServerConfig> {
    let dir = tempfile::tempdir().unwrap();
    let hostnames = vec!["localhost".to_owned()];
    let identity = aiden_remote_tls::load_or_create_tls_identity(&aiden_remote_tls::TlsIdentityOptions::new(
        &dir.path().join("tls"),
        &hostnames,
        now_ms(),
    ))
    .unwrap();
    aiden_remote_tls::server_config(&identity).unwrap()
}

struct PlainResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl PlainResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        aiden_json::parse(std::str::from_utf8(&self.body).unwrap()).unwrap()
    }

    fn error_object(&self) -> Value {
        self.json().get("error").cloned().unwrap()
    }
}

async fn write_plain_request(
    stream: &mut TcpStream,
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) {
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n", addr.port());
    for (name, value) in headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw.push_str("\r\n");
    stream.write_all(raw.as_bytes()).await.unwrap();
    if let Some(body) = body {
        stream.write_all(body).await.unwrap();
    }
    stream.flush().await.unwrap();
}

async fn read_plain_response(stream: TcpStream) -> std::io::Result<PlainResponse> {
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let n = reader.read_line(&mut status_line).await?;
    if n == 0 {
        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "empty response"));
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, status_line))?;
    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let val = value.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().ok();
            } else if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
            headers.push((key, val));
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            let mut size_line = String::new();
            reader.read_line(&mut size_line).await?;
            let hex = size_line.trim().split(';').next().unwrap_or("0");
            let size = usize::from_str_radix(hex, 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            let mut chunk = vec![0u8; size];
            reader.read_exact(&mut chunk).await?;
            body.extend_from_slice(&chunk);
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
    } else if let Some(len) = content_length {
        body = vec![0u8; len];
        reader.read_exact(&mut body).await?;
    } else {
        reader.read_to_end(&mut body).await?;
    }
    Ok(PlainResponse { status, headers, body })
}

struct HostFixture {
    addr: SocketAddr,
    prefix: String,
    server: RunningServer,
    requests: Arc<PairingRequestService>,
    registry: Arc<StateRegistry>,
    logs: Arc<Mutex<Vec<RequestLog>>>,
    transports: Arc<Mutex<Vec<PairingRequestTransport>>>,
    accepting: Arc<AtomicBool>,
}

impl HostFixture {
    async fn start(wired: bool, accept_stripped_base_path: bool) -> Self {
        let now_cell = Arc::new(AtomicI64::new(now_ms()));
        let registry = memory_registry(now_cell);
        let instance_id = registry.snapshot().await.unwrap().instance_id;
        let accepting = Arc::new(AtomicBool::new(true));
        let transports: Arc<Mutex<Vec<PairingRequestTransport>>> = Arc::new(Mutex::new(Vec::new()));
        let spki_pin = spki();

        let requests = Arc::new(PairingRequestService::new(PairingRequestDependencies {
            instance_id: instance_id.clone(),
            devices: registry.clone(),
            accepting: {
                let accepting = Arc::clone(&accepting);
                Arc::new(move || accepting.load(Ordering::SeqCst))
            },
            admission: Arc::new(|| {
                Some(PairingAdmissionWindow { id: "test-host-window".to_owned(), expires_at: i64::MAX })
            }),
            resolve_transport: {
                let transports = Arc::clone(&transports);
                Arc::new(move |transport| {
                    transports.lock().unwrap().push(transport);
                    let spki_pin = spki_pin.clone();
                    Box::pin(async move {
                        Ok(PairingRequestTransportIdentity {
                            endpoint: match transport {
                                PairingRequestTransport::Lan => LAN_ENDPOINT.to_owned(),
                                PairingRequestTransport::Tailscale => TAILSCALE_ENDPOINT.to_owned(),
                            },
                            server_spki_sha256: spki_pin,
                            trust: PairingRequestTrust::System,
                        })
                    })
                })
            },
            display_name: Arc::new(|| "Studio Mac".to_owned()),
            bot_capabilities_supported: Arc::new(|| true),
            host_capabilities_supported: Arc::new(|| true),
            progress_capability_supported: None,
            on_changed: None,
            now: Arc::new(now_ms),
            random: Arc::new(OsRandom),
            schedule: None,
            poll_timeout_ms: Some(2_000),
        }));

        let logs: Arc<Mutex<Vec<RequestLog>>> = Arc::new(Mutex::new(Vec::new()));
        let log_sink = Arc::clone(&logs);
        let pairing = Arc::new(PairingService::new(
            &instance_id,
            registry.clone(),
            PairingDependencies { now: Arc::new(now_ms), random: Arc::new(OsRandom) },
            pairing_hooks(
                HostSupport { stream_replay: false, bots: true, skills: false, questions: false },
                Arc::new(|| "Studio Mac".to_owned()),
            ),
        ));

        let mut extensions = RouterExtensions::default();
        if wired {
            extensions.pairing_requests = Some(Arc::clone(&requests));
        }

        let router = Arc::new(
            Router::new(RouterDeps {
                instance_id,
                display_name: Arc::new(|| "Studio Mac".to_owned()),
                app_version: "0.52.0".to_owned(),
                platform: Some("mac".to_owned()),
                host_platform: "darwin",
                host_kind: "desktop",
                connection_mode: Arc::new(|| "both".to_owned()),
                devices: registry.clone(),
                pairing: Some(pairing),
                chats: None,
                streams: None,
                workspaces: None,
                models: None,
                usage: None,
                now: Arc::new(now_ms),
                random: Arc::new(OsRandom),
                log: Arc::new(move |entry: &RequestLog| log_sink.lock().unwrap().push(entry.clone())),
                sse: SseTiming::default(),
                shutdown: CancellationToken::new(),
            })
            .with_extensions(extensions),
        );

        let options = ListenerOptions {
            port: 0,
            bind: BindMode::Loopback,
            tls: TlsConfigCell::new(dummy_tls()),
            max_connections: 64,
            request_timeout: Duration::from_secs(30),
            keep_alive_timeout: Duration::from_secs(30),
            bind_refusal: None,
            plaintext: true,
            admit: None,
            accept_stripped_base_path,
        };
        let listener = bind(&options).await.unwrap();
        let server = serve(router, listener, &options).unwrap();
        let addr = server.local_addr;
        let prefix = if accept_stripped_base_path { String::new() } else { "/api/aiden/v1".to_owned() };
        Self { addr, prefix, server, requests, registry, logs, transports, accepting }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.prefix)
    }

    async fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&Value>) -> PlainResponse {
        let mut stream = TcpStream::connect(self.addr).await.unwrap();
        let encoded = body.map(aiden_json::to_string);
        let mut all_headers: Vec<(&str, &str)> = headers.to_vec();
        if body.is_some() && !all_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
            all_headers.push(("content-type", "application/json"));
        }
        write_plain_request(
            &mut stream,
            self.addr,
            method,
            &self.url(path),
            &all_headers,
            encoded.as_deref().map(str::as_bytes),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(10), read_plain_response(stream))
            .await
            .expect("HTTP response within 10s")
            .unwrap()
    }

    async fn close(self) {
        self.requests.close().await;
        self.server.stop(Duration::from_secs(2)).await;
    }
}

async fn admissions(app: &HostFixture, headers: &[(&str, &str)], attempts: usize) -> Vec<u16> {
    let mut statuses = Vec::with_capacity(attempts);
    for _ in 0..attempts {
        let keys = generate_requester_key_pair(&OsRandom).unwrap();
        let response = app
            .request(
                "POST",
                "/pairing/requests",
                headers,
                Some(&json!({"deviceName": "Mac", "deviceType": "mac", "publicKey": keys.public_key.as_str()})),
            )
            .await;
        statuses.push(response.status);
    }
    statuses
}

/// ts: an approved request round-trips over HTTP and its credential authenticates /server
#[tokio::test]
async fn an_approved_request_round_trips_over_http_and_its_credential_authenticates_server() {
    let app = HostFixture::start(true, false).await;

    let health = app.request("GET", "/health?detail=host", &[], None).await.json();
    assert_eq!(health.get("pairingRequests").and_then(Value::as_bool), Some(true));

    let keys = generate_requester_key_pair(&OsRandom).unwrap();
    let created_response = app
        .request(
            "POST",
            "/pairing/requests",
            &[],
            Some(&json!({
                "deviceName": "Travel MacBook",
                "deviceType": "mac",
                "publicKey": keys.public_key.as_str(),
                "clientVersion": "0.52.0",
            })),
        )
        .await;
    assert_eq!(created_response.status, 201);
    let created = created_response.json();
    let mut created_keys: Vec<&str> = created.as_object().unwrap().keys().map(String::as_str).collect();
    created_keys.sort_unstable();
    assert_eq!(created_keys, vec!["expiresAt", "hostCommitment", "pollSecret", "requestId"]);
    assert_eq!(*app.transports.lock().unwrap(), vec![PairingRequestTransport::Lan]);

    let request_id = created.get("requestId").and_then(Value::as_str).unwrap().to_owned();
    let poll_secret = created.get("pollSecret").and_then(Value::as_str).unwrap().to_owned();
    let host_commitment = created.get("hostCommitment").and_then(Value::as_str).unwrap().to_owned();
    let secret_header = [("aiden-pairing-secret", poll_secret.as_str())];

    let requester_nonce = OsRandom.bytes(32).unwrap();
    let requester_nonce_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&requester_nonce);
    let revealed = app
        .request(
            "POST",
            &format!("/pairing/requests/{request_id}/reveal"),
            &secret_header,
            Some(&json!({"requesterNonce": requester_nonce_b64.as_str()})),
        )
        .await;
    assert_eq!(revealed.status, 200);
    let host_nonce_b64 = revealed.json().get("hostNonce").and_then(Value::as_str).unwrap().to_owned();
    let host_nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&host_nonce_b64).unwrap();
    assert_eq!(pairing_request_commitment(&request_id, host_nonce.as_slice()).unwrap(), host_commitment);
    let spki_pin = spki();
    let match_code = pairing_request_match_code(&MatchCodeInput {
        requester_public_key: &keys.public_key,
        server_spki_sha256: &spki_pin,
        request_id: &request_id,
        requester_nonce: requester_nonce.as_slice().into(),
        host_nonce: host_nonce.as_slice().into(),
    })
    .unwrap();
    assert_eq!(app.requests.list()[0].match_code, match_code);

    let addr = app.addr;
    let poll_url = app.url(&format!("/pairing/requests/{request_id}"));
    let secret_clone = poll_secret.clone();
    let polling = tokio::spawn(async move {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        write_plain_request(
            &mut stream,
            addr,
            "GET",
            &poll_url,
            &[("aiden-pairing-secret", secret_clone.as_str())],
            None,
        )
        .await;
        read_plain_response(stream).await.unwrap()
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        app.requests.respond(&request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        aiden_remote_host::pairing_requests::PairingRequestState::Approved
    );
    let poll_response = polling.await.unwrap();
    assert_eq!(poll_response.status, 200);
    let status = poll_response.json();
    assert_eq!(status.get("state").and_then(Value::as_str), Some("approved"));

    let envelope: PairingRequestEnvelope = aiden_json::from_value(status.get("envelope").unwrap().clone()).unwrap();
    let grant = open_pairing_request_grant(&envelope, &request_id, &keys, Some(LAN_ENDPOINT), Some(&spki_pin)).unwrap();

    let auth_header = format!("Bearer {}", grant.credential);
    let server = app
        .request("GET", "/server", &[("authorization", auth_header.as_str()), ("aiden-protocol-version", "1")], None)
        .await;
    assert_eq!(server.status, 200);
    let projection = server.json();
    assert_eq!(projection.get("instanceId").and_then(Value::as_str), Some(grant.instance_id.as_str()));
    assert_eq!(projection.get("deviceName").and_then(Value::as_str), Some("Travel MacBook"));

    let stored = app.registry.list_devices().await.unwrap().into_iter().find(|d| d.name == "Travel MacBook").unwrap();
    assert!(stored.capabilities.contains(&aiden_remote_proto::Capability::RunsControl));
    let proj_caps: Vec<&str> =
        projection.get("capabilities").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(!proj_caps.contains(&"runs:control"));
    let server_caps: BTreeSet<&str> = projection
        .get("serverCapabilities")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(proj_caps.iter().all(|c| server_caps.contains(c)), "{projection:?}");
    let features: Vec<&str> =
        projection.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(features.contains(&"pairing-requests-v1"));

    // Request logs carry the route template, never the request id.
    let logs = app.logs.lock().unwrap().clone();
    let request_logs: Vec<&RequestLog> = logs.iter().filter(|e| e.route.starts_with("pairingRequest")).collect();
    assert!(request_logs.len() >= 3);
    for entry in &request_logs {
        assert!(!format!("{entry:?}").contains(&request_id));
    }
    assert!(request_logs.iter().any(|e| e.route_path.as_deref() == Some("/pairing/requests/:requestId/reveal")));

    app.close().await;
}

/// ts: request routes refuse phones, browsers, bad secrets and a closed host with stable errors
#[tokio::test]
async fn request_routes_refuse_phones_browsers_bad_secrets_and_a_closed_host_with_stable_errors() {
    let app = HostFixture::start(true, false).await;
    let public_key = generate_requester_key_pair(&OsRandom).unwrap().public_key;

    let phone = app
        .request(
            "POST",
            "/pairing/requests",
            &[],
            Some(&json!({"deviceName": "iPhone", "deviceType": "iphone", "publicKey": public_key.as_str()})),
        )
        .await;
    assert_eq!(phone.status, 403);
    assert_eq!(phone.error_object().get("code").and_then(Value::as_str), Some("capability_denied"));

    let browser = app
        .request(
            "POST",
            "/pairing/requests",
            &[("origin", "https://evil.example")],
            Some(&json!({"deviceName": "Mac", "deviceType": "mac", "publicKey": public_key.as_str()})),
        )
        .await;
    assert_eq!(browser.status, 403);

    let created = app
        .request(
            "POST",
            "/pairing/requests",
            &[],
            Some(&json!({"deviceName": "Mac", "deviceType": "linux", "publicKey": public_key.as_str()})),
        )
        .await
        .json();
    let request_id = created.get("requestId").and_then(Value::as_str).unwrap().to_owned();
    let poll_secret = created.get("pollSecret").and_then(Value::as_str).unwrap().to_owned();

    let random_secret = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(OsRandom.bytes(32).unwrap());
    let wrong_header_sets: Vec<Vec<(&str, &str)>> =
        vec![vec![], vec![("aiden-pairing-secret", random_secret.as_str())]];
    for headers in wrong_header_sets {
        let poll = app.request("GET", &format!("/pairing/requests/{request_id}"), &headers, None).await;
        assert_eq!(poll.status, 404);
        assert_eq!(poll.error_object().get("code").and_then(Value::as_str), Some("not_found"));
    }

    let secret_header = [("aiden-pairing-secret", poll_secret.as_str())];
    for path in [
        "/pairing/requests/not-a-request-id".to_owned(),
        format!("/pairing/requests/{request_id}/approve"),
        format!("/pairing/requests/{request_id}?secret={poll_secret}"),
    ] {
        let response = app.request("GET", &path, &secret_header, None).await;
        assert!(matches!(response.status, 400 | 404), "{path}: {}", response.status);
    }
    let list_all = app.request("GET", "/pairing/requests", &[], None).await;
    assert_eq!(list_all.status, 404);

    let cancelled = app.request("DELETE", &format!("/pairing/requests/{request_id}"), &secret_header, None).await;
    assert_eq!(cancelled.json(), json!({"requestId": request_id.as_str(), "state": "cancelled"}));
    let after = app.request("GET", &format!("/pairing/requests/{request_id}"), &secret_header, None).await.json();
    assert_eq!(after.get("state").and_then(Value::as_str), Some("cancelled"));
    assert!(after.get("envelope").is_none());

    app.accepting.store(false, Ordering::SeqCst);
    assert_eq!(
        app.request("GET", "/health?detail=host", &[], None)
            .await
            .json()
            .get("pairingRequests")
            .and_then(Value::as_bool),
        Some(false)
    );
    let refused = app
        .request(
            "POST",
            "/pairing/requests",
            &[],
            Some(&json!({"deviceName": "Mac", "deviceType": "mac", "publicKey": public_key.as_str()})),
        )
        .await;
    assert_eq!(refused.status, 403);
    assert_eq!(refused.error_object().get("code").and_then(Value::as_str), Some("pairing_closed"));

    app.close().await;
}

/// ts: admission limits are reported as retryable with a retry delay
#[tokio::test]
async fn admission_limits_are_reported_as_retryable_with_a_retry_delay() {
    let app = HostFixture::start(true, false).await;
    let public_key = generate_requester_key_pair(&OsRandom).unwrap().public_key;
    let mut statuses = Vec::new();
    let mut limited: Option<Value> = None;
    let mut retry_after_header: Option<String> = None;

    for _ in 0..6 {
        let response = app
            .request(
                "POST",
                "/pairing/requests",
                &[],
                Some(&json!({"deviceName": "Mac", "deviceType": "mac", "publicKey": public_key.as_str()})),
            )
            .await;
        statuses.push(response.status);
        if response.status == 429 {
            retry_after_header = response.header("retry-after").map(str::to_owned);
            limited = Some(response.error_object());
        }
    }
    assert_eq!(&statuses[..2], &[201, 201]);
    assert_eq!(*statuses.last().unwrap(), 429);
    let limited = limited.unwrap();
    assert_eq!(limited.get("code").and_then(Value::as_str), Some("rate_limited"));
    assert_eq!(limited.get("retryable").and_then(Value::as_bool), Some(true));
    let retry_after_seconds =
        limited.get("details").and_then(|d| d.get("retryAfterSeconds")).and_then(Value::as_f64).unwrap();
    let header_val: i64 = retry_after_header.unwrap().parse().unwrap();
    assert!(header_val as f64 >= retry_after_seconds);
    assert!(header_val > 0);

    app.close().await;
}

/// ts: requests through Tailscale Serve resolve the Tailscale identity
#[tokio::test]
async fn requests_through_tailscale_serve_resolve_the_tailscale_identity() {
    let app = HostFixture::start(true, true).await;
    let public_key = generate_requester_key_pair(&OsRandom).unwrap().public_key;
    let response = app
        .request(
            "POST",
            "/pairing/requests",
            &[],
            Some(&json!({"deviceName": "Mac", "deviceType": "mac", "publicKey": public_key.as_str()})),
        )
        .await;
    assert_eq!(response.status, 201);
    assert_eq!(*app.transports.lock().unwrap(), vec![PairingRequestTransport::Tailscale]);
    app.close().await;
}

/// ts: tailnet peers behind Tailscale Serve keep separate admission budgets
#[tokio::test]
async fn tailnet_peers_behind_tailscale_serve_keep_separate_admission_budgets() {
    let app = HostFixture::start(true, true).await;
    let noisy = admissions(&app, &[("x-forwarded-for", "100.64.0.7")], 6).await;
    assert_eq!(*noisy.last().unwrap(), 429, "one peer still reaches its own limit");
    let other = admissions(&app, &[("x-forwarded-for", "100.64.0.8")], 1).await;
    assert_eq!(other, vec![201], "another tailnet device can still ask to pair");
    app.close().await;
}

/// ts: forwarding headers sent straight to the LAN listener do not reset a source's budget
#[tokio::test]
async fn forwarding_headers_sent_straight_to_the_lan_listener_do_not_reset_a_source_s_budget() {
    let app = HostFixture::start(true, false).await;
    let mut statuses = Vec::new();
    for index in 0..6 {
        let header_value = format!("198.51.100.{index}");
        statuses.extend(admissions(&app, &[("x-forwarded-for", header_value.as_str())], 1).await);
    }
    assert_eq!(*statuses.last().unwrap(), 429);
    app.close().await;
}

/// ts: a host without the request service answers the routes as not found
#[tokio::test]
async fn a_host_without_the_request_service_answers_the_routes_as_not_found() {
    let app = HostFixture::start(false, false).await;
    let public_key = generate_requester_key_pair(&OsRandom).unwrap().public_key;
    let response = app
        .request(
            "POST",
            "/pairing/requests",
            &[],
            Some(&json!({"deviceName": "Mac", "deviceType": "mac", "publicKey": public_key.as_str()})),
        )
        .await;
    assert_eq!(response.status, 404);
    assert_eq!(response.error_object().get("code").and_then(Value::as_str), Some("not_found"));
    assert_eq!(
        app.request("GET", "/health?detail=host", &[], None)
            .await
            .json()
            .get("pairingRequests")
            .and_then(Value::as_bool),
        Some(false)
    );
    app.close().await;
}

/// ts: a long-poll the requester abandons never counts as collecting the credential
#[tokio::test]
async fn a_long_poll_the_requester_abandons_never_counts_as_collecting_the_credential() {
    let app = HostFixture::start(true, false).await;
    let keys = generate_requester_key_pair(&OsRandom).unwrap();
    let created = app
        .request(
            "POST",
            "/pairing/requests",
            &[],
            Some(&json!({"deviceName": "Mac", "deviceType": "mac", "publicKey": keys.public_key.as_str()})),
        )
        .await
        .json();
    let request_id = created.get("requestId").and_then(Value::as_str).unwrap().to_owned();
    let poll_secret = created.get("pollSecret").and_then(Value::as_str).unwrap().to_owned();
    let secret_header = [("aiden-pairing-secret", poll_secret.as_str())];

    let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(OsRandom.bytes(32).unwrap());
    app.request(
        "POST",
        &format!("/pairing/requests/{request_id}/reveal"),
        &secret_header,
        Some(&json!({"requesterNonce": nonce.as_str()})),
    )
    .await;

    // Open a real TCP connection, send the long-poll GET, wait 50 ms, then drop the socket
    // (simulating AbortController.abort()).
    let mut stream = TcpStream::connect(app.addr).await.unwrap();
    write_plain_request(
        &mut stream,
        app.addr,
        "GET",
        &app.url(&format!("/pairing/requests/{request_id}")),
        &secret_header,
        None,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(stream);
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(
        app.requests.respond(&request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        aiden_remote_host::pairing_requests::PairingRequestState::Approved
    );
    // Nobody received the envelope, so a requester cancel revokes the grant instead of leaving a
    // live credential behind.
    let cancelled = app.request("DELETE", &format!("/pairing/requests/{request_id}"), &secret_header, None).await;
    assert_eq!(cancelled.json(), json!({"requestId": request_id.as_str(), "state": "cancelled"}));
    let devices = app.registry.list_devices().await.unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].revoked_at.is_some());

    app.close().await;
}
