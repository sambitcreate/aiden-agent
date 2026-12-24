//! port-of: main/services/peer-transport.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_peer::pairing::PairingExpectation;
use aiden_peer::types::PeerConnectionFailure;
use aiden_peer::{
    LookupAddress, LookupError, LookupFn, MAX_PEER_UPLOAD_BYTES, PeerEventFrames, PeerHostRegistry,
    PeerHostRegistryOptions, PeerHostStorage, PeerIdentityErrorSource, PeerPairing, PeerPairingOptions, PeerPlatform,
    PeerRequest, PeerStreamEndReason, PeerTransport, PeerTransportErrorCode, PeerTrust, StoredPeerHost,
    assert_peer_pairing_expiry, decrypt_peer_pairing, parse_peer_error_envelope, peer_connection_failure,
    peer_operation_request, peer_operation_result, peer_raw_upload_request, peer_status_error,
};
use aiden_remote_crypto::OsRandom;
use aiden_remote_host::HostResult;
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions};
use aiden_remote_host::pairing::{PairingDependencies, PairingService, PairingTransport};
use aiden_remote_host::state::{AuthenticatedDevice, DeviceProjection, DeviceType, IssueDeviceInput, IssuedCredential};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_remote_server::bots::{BotSessionAudience, RemoteBotSessionHost, RemoteBotsExtensions};
use aiden_remote_server::chats::LEGACY_BOT_TURN_MESSAGE;
use aiden_remote_server::devices::{Authorization, Devices, HostSupport, pairing_hooks};
use aiden_remote_server::http::{HeaderPairs, ReplyBody};
use aiden_remote_server::router::{BytesBody, Request, Router, RouterDeps};
use aiden_remote_server::sse::{SseCursor, SseTiming};
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity, parse_certificate_pem};
use async_trait::async_trait;
use base64::Engine as _;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

use crate::support::now_ms;

/// ts: desktop manual pairing consumes the native clients' canonical cryptographic vector
#[test]
fn desktop_manual_pairing_consumes_the_native_clients_canonical_cryptographic_vector() {
    let raw = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/manual-pairing-vector.json");
    let vector = aiden_json::parse(&raw).unwrap();
    let envelope = vector.get("bootstrap").unwrap();
    let payload = aiden_json::parse(vector.get("payload").unwrap().as_str().unwrap()).unwrap();
    let endpoint = payload.get("bootstrap").unwrap().get("endpoint").unwrap().as_str().unwrap();
    let code = vector.get("code").unwrap().as_str().unwrap();
    let expires_at = envelope.get("expiresAt").unwrap().as_str().unwrap();
    let expires_ms = aiden_peer::pairing::parse_iso_ms(expires_at).unwrap();
    let decoded =
        decrypt_peer_pairing(envelope, code, PairingExpectation::Endpoint(endpoint), expires_ms - 1_000).unwrap();
    assert_eq!(decoded.trust.endpoint, endpoint);
    assert!(
        decrypt_peer_pairing(
            envelope,
            "0000-0000-0000-0000-0000",
            PairingExpectation::Endpoint(endpoint),
            expires_ms - 1_000,
        )
        .is_err()
    );
}

/// ts: closed peer operations reject injected routes and require mutation identity
#[test]
fn closed_peer_operations_reject_injected_routes_and_require_mutation_identity() {
    for operation in ["cancel", "respondApproval"] {
        assert!(peer_operation_request(&json!({ "operation": operation, "resourceId": "resource" })).is_err());
        let key = "k".repeat(32);
        let req = peer_operation_request(&json!({
            "operation": operation,
            "resourceId": "resource",
            "idempotencyKey": key,
        }))
        .unwrap();
        assert_eq!(req.idempotency_key.as_deref(), Some(key.as_str()));
    }
    assert!(peer_operation_request(&json!({ "operation": "send", "resourceId": "chat" })).is_err());
    assert!(peer_operation_request(&json!({ "operation": "server", "path": "/secrets" })).is_err());
    assert!(peer_operation_request(&json!({ "operation": "unknown" })).is_err());

    let file_req = peer_operation_request(&json!({
        "operation": "file",
        "workspaceId": "work",
        "resourceId": "file_handle",
    }))
    .unwrap();
    assert_eq!(file_req.method.as_deref(), Some("GET"));
    assert_eq!(file_req.path, "/workspaces/work/files/file_handle");

    let err =
        peer_operation_result(&json!({ "operation": "server" }), Some(json!({ "nested": { "credential": "secret" } })))
            .unwrap_err();
    assert!(err.contains("response contract"), "got: {err}");
    assert!(peer_operation_result(&json!({ "operation": "chat" }), Some(json!({ "id": "missing-fields" }))).is_err());
}

struct FixedDevices {
    issued: Arc<Mutex<Vec<Vec<String>>>>,
    grants: Arc<Mutex<Vec<Capability>>>,
}

impl aiden_remote_host::pairing::PairingDevices for FixedDevices {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
        let caps_vec = input.capabilities.unwrap_or_default();
        let caps: Vec<String> = caps_vec.iter().map(|c| c.as_str().to_owned()).collect();
        self.issued.lock().unwrap().push(caps);
        let device = DeviceProjection {
            id: "device_tls".to_owned(),
            name: input.name,
            device_type: input.device_type.unwrap_or(DeviceType::Mac),
            client_version: input.client_version,
            capabilities: caps_vec,
            created_at: now_ms(),
            last_seen_at: 0,
            revoked_at: None,
        };
        Box::pin(async move { Ok(IssuedCredential { credential: "a".repeat(43), device }) })
    }

    fn revoke_device<'a>(&'a self, _id: &'a str) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(async { Ok(true) })
    }
}

impl Devices for FixedDevices {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        let ok = credential == "a".repeat(43);
        let grants = self.grants.lock().unwrap().clone();
        Box::pin(async move {
            if !ok {
                return Ok(None);
            }
            Ok(Some(AuthenticatedDevice {
                id: "device_tls".to_owned(),
                name: "Desktop".to_owned(),
                device_type: DeviceType::Mac,
                capabilities: grants,
                accepts_bot_capabilities: true,
                accepts_progress_capabilities: true,
                revoked: false,
            }))
        })
    }

    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> HostResult<Authorization> {
        Ok(Box::new(()))
    }

    fn update_device_name<'a>(&'a self, _id: &'a str, _name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn upgrade_capabilities<'a>(
        &'a self,
        _id: &'a str,
        _capabilities: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        Box::pin(async { Ok(None) })
    }
}

struct VecHostStorage(Arc<Mutex<Vec<StoredPeerHost>>>);

#[async_trait]
impl PeerHostStorage for VecHostStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.0.lock().unwrap().clone())
    }

    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        *self.0.lock().unwrap() = hosts;
        Ok(())
    }
}

/// ts: real HTTPS verifies CA and SPKI, rejects redirects/oversized JSON, and parses chunked SSE
#[tokio::test]
async fn real_https_verifies_ca_and_spki_rejects_redirects_oversized_json_and_parses_chunked_sse() {
    let dir = tempfile::tempdir().unwrap();
    let hostnames = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
    let identity = load_or_create_tls_identity(&TlsIdentityOptions::new(dir.path(), &hostnames, now_ms())).unwrap();
    let issued_caps = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let devices = Arc::new(FixedDevices {
        issued: issued_caps.clone(),
        grants: Arc::new(Mutex::new(vec![Capability::ServerRead])),
    });
    let display_name: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(|| "TLS fixture".to_owned());
    let support = HostSupport { stream_replay: true, bots: false, skills: true, questions: true };
    let mut hooks = pairing_hooks(support, display_name.clone());
    hooks.host_capabilities_supported = Arc::new(|| true);
    let pairing_service = Arc::new(PairingService::new(
        "host_tls",
        devices.clone(),
        PairingDependencies { now: Arc::new(now_ms), random: Arc::new(OsRandom) },
        hooks,
    ));
    let deps = RouterDeps {
        instance_id: "host_tls".to_owned(),
        display_name,
        app_version: "1".to_owned(),
        platform: Some("mac".to_owned()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_owned()),
        devices: devices.clone(),
        pairing: Some(pairing_service.clone()),
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(now_ms),
        random: Arc::new(OsRandom),
        log: Arc::new(|_| {}),
        sse: SseTiming::default(),
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let router = Arc::new(Router::new(deps));

    let redirected = Arc::new(AtomicUsize::new(0));
    let received_requests = Arc::new(AtomicUsize::new(0));
    let (live_tx_slot, slow_tx_slot): (
        Arc<Mutex<Option<mpsc::UnboundedSender<Option<String>>>>>,
        Arc<Mutex<Option<mpsc::UnboundedSender<Option<String>>>>>,
    ) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let slow_arrived = Arc::new(tokio::sync::Notify::new());

    let tls_cfg = aiden_remote_tls::server_config(&identity).unwrap();
    let acceptor = TlsAcceptor::from(tls_cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = tokio_util::sync::CancellationToken::new();

    let server_stop = stop.clone();
    let server_router = router.clone();
    let server_redir = redirected.clone();
    let server_recv = received_requests.clone();
    let server_live = live_tx_slot.clone();
    let server_slow = slow_tx_slot.clone();
    let server_slow_notify = slow_arrived.clone();

    let server_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = server_stop.cancelled() => break,
                res = listener.accept() => {
                    let Ok((stream, peer_addr)) = res else { break };
                    let acceptor = acceptor.clone();
                    let router = server_router.clone();
                    let redir = server_redir.clone();
                    let recv = server_recv.clone();
                    let live_slot = server_live.clone();
                    let slow_slot = server_slow.clone();
                    let slow_notify = server_slow_notify.clone();
                    let conn_stop = server_stop.clone();
                    tokio::spawn(async move {
                        let Ok(tls) = acceptor.accept(stream).await else { return };
                        let mut reader = BufReader::new(tls);
                        let mut req_line = String::new();
                        let Ok(n) = reader.read_line(&mut req_line).await else { return };
                        if n == 0 { return; }
                        let mut parts = req_line.split_whitespace();
                        let method = parts.next().unwrap_or("GET").to_owned();
                        let target = parts.next().unwrap_or("/").to_owned();
                        let mut headers = Vec::new();
                        let mut content_length: usize = 0;
                        loop {
                            let mut h = String::new();
                            let Ok(hn) = reader.read_line(&mut h).await else { return };
                            if hn == 0 || h == "\r\n" || h == "\n" { break; }
                            if let Some((k, v)) = h.trim_end().split_once(':') {
                                let kl = k.trim().to_ascii_lowercase();
                                let vl = v.trim().to_owned();
                                if kl == "content-length" {
                                    content_length = vl.parse().unwrap_or(0);
                                }
                                headers.push((kl, vl));
                            }
                        }
                        let mut body = vec![0u8; content_length];
                        if content_length > 0 && reader.read_exact(&mut body).await.is_err() {
                            return;
                        }
                        recv.fetch_add(1, Ordering::SeqCst);
                        let mut tls = reader.into_inner();
                        if target.ends_with("/pairing/exchange") || target.ends_with("/server") {
                            let mut hp = HeaderPairs::default();
                            for (k, v) in &headers {
                                hp.push(k, v);
                            }
                            let req = Request {
                                method,
                                target,
                                headers: hp,
                                body: Box::new(BytesBody(body)),
                                peer: Some(peer_addr.ip()),
                                tailscale: false,
                                aborted: None,
                                abort: None,
                            };
                            let reply = router.handle(req).await;
                            let status = reply.status;
                            let mut head = format!("HTTP/1.1 {status} OK\r\n");
                            for (k, v) in &reply.headers {
                                head.push_str(&format!("{k}: {v}\r\n"));
                            }
                            let bytes = match reply.body {
                                ReplyBody::Full(b) => b,
                                _ => Vec::new(),
                            };
                            head.push_str(&format!("content-length: {}\r\nconnection: close\r\n\r\n", bytes.len()));
                            let _ignored = tls.write_all(head.as_bytes()).await;
                            let _ignored = tls.write_all(&bytes).await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/redirect") {
                            let _ignored = tls.write_all(b"HTTP/1.1 302 Found\r\nLocation: /target\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target == "/target" {
                            redir.fetch_add(1, Ordering::SeqCst);
                        }
                        // The connection ends before the declared length.
                        if target.ends_with("/truncated-error") || target.ends_with("/truncated-json") {
                            let status = if target.ends_with("/truncated-error") { "503 Unavailable" } else { "200 OK" };
                            let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n{{\"error\":{{\"code\":\"x\"}}}}");
                            let _ignored = tls.write_all(head.as_bytes()).await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/never-answers") {
                            conn_stop.cancelled().await;
                            return;
                        }
                        if target.ends_with("/slow-open") {
                            let (tx, mut rx) = mpsc::unbounded_channel::<Option<String>>();
                            *slow_slot.lock().unwrap() = Some(tx);
                            slow_notify.notify_waiters();
                            while let Some(chunk) = rx.recv().await {
                                match chunk {
                                    Some(text) => {
                                        if tls.write_all(text.as_bytes()).await.is_err() { return; }
                                        let _ignored = tls.flush().await;
                                    }
                                    None => break,
                                }
                            }
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/live") {
                            let (tx, mut rx) = mpsc::unbounded_channel::<Option<String>>();
                            *live_slot.lock().unwrap() = Some(tx);
                            let _ignored = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: start\n\n").await;
                            let _ignored = tls.flush().await;
                            while let Some(chunk) = rx.recv().await {
                                match chunk {
                                    Some(text) => {
                                        if tls.write_all(text.as_bytes()).await.is_err() { return; }
                                        let _ignored = tls.flush().await;
                                    }
                                    None => break,
                                }
                            }
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/denied") {
                            let b = r#"{"error":{"code":"capability_denied","message":"No.","retryable":false}}"#;
                            let resp = format!("HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                            let _ignored = tls.write_all(resp.as_bytes()).await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/revoked") {
                            let b = r#"{"error":{"code":"credential_revoked","message":"No.","retryable":false}}"#;
                            let resp = format!("HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                            let _ignored = tls.write_all(resp.as_bytes()).await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/resume") {
                            let last_id = headers
                                .iter()
                                .find(|(k, _)| k == "last-event-id")
                                .map(|(_, v)| v.as_str())
                                .unwrap_or("none");
                            let b = format!("data: {last_id}\n\n");
                            let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                            let _ignored = tls.write_all(resp.as_bytes()).await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/upload") {
                            let b = format!(r#"{{"received":{}}}"#, body.len());
                            let resp = format!("HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                            let _ignored = tls.write_all(resp.as_bytes()).await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        if target.ends_with("/events") {
                            // Node's `response.write(a); response.end(b)`: chunked transfer encoding, the
                            // frame split mid-JSON across two separately flushed writes.
                            let _ignored = tls
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                .await;
                            for part in [": hello\n\nid: 1\ndata: {\"text\":", "\"hello\"}\n\n"] {
                                let chunk = format!("{:x}\r\n{part}\r\n", part.len());
                                let _ignored = tls.write_all(chunk.as_bytes()).await;
                                let _ignored = tls.flush().await;
                                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                            }
                            let _ignored = tls.write_all(b"0\r\n\r\n").await;
                            let _ignored = tls.shutdown().await;
                            return;
                        }
                        let b = if target.ends_with("/large") {
                            format!(r#"{{"text":"{}"}}"#, "a".repeat(1_048_576))
                        } else {
                            r#"{"ok":true}"#.to_owned()
                        };
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                        let _ignored = tls.write_all(resp.as_bytes()).await;
                        let _ignored = tls.shutdown().await;
                    });
                }
            }
        }
    });

    let ca_der = parse_certificate_pem(&identity.ca_certificate, "ca").unwrap().der;
    let trust = PeerTrust {
        endpoint: format!("https://127.0.0.1:{port}/api/aiden/v1"),
        server_spki_sha256: identity.server_spki_sha256.clone(),
        ca_certificate_der_base64: Some(base64::engine::general_purpose::STANDARD.encode(&ca_der)),
    };
    let client = PeerTransport::new(trust.clone()).unwrap();

    let err = client
        .json(PeerRequest { path: "/never-answers".to_owned(), timeout_ms: Some(50), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.failure, Some(PeerConnectionFailure::Timeout));

    let bad_dns_lookup: LookupFn = Arc::new(|_, _| Err(LookupError::new("ENOTFOUND", "private endpoint text")));
    let bad_dns = PeerTransport::with_lookup(
        PeerTrust { endpoint: "https://missing.example/api/aiden/v1".to_owned(), ..trust.clone() },
        bad_dns_lookup,
    )
    .unwrap();
    let err = bad_dns.json(PeerRequest { path: "/server".to_owned(), ..Default::default() }).await.unwrap_err();
    assert_eq!(err.failure, Some(PeerConnectionFailure::Dns));
    assert!(!err.message.contains("private"));

    let srv = client
        .json(PeerRequest { path: "/server".to_owned(), credential: Some("a".repeat(43)), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(srv.get("name").and_then(Value::as_str), Some("TLS fixture"));

    let saved = Arc::new(Mutex::new(Vec::<StoredPeerHost>::new()));
    let registry = PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(VecHostStorage(saved.clone())),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("different_local_host".to_owned()) })),
        client_version: "1".to_owned(),
        device_name: "Desktop".to_owned(),
        platform: PeerPlatform::Mac,
        now: None,
        client: None,
        bootstrap: None,
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    });
    let opened = pairing_service.begin(&trust.endpoint, &trust.server_spki_sha256, PairingTransport::Lan).unwrap();
    let view = registry
        .pair(
            PeerPairing {
                trust: trust.clone(),
                instance_id: opened.bootstrap.get("instanceId").unwrap().as_str().unwrap().to_owned(),
                secret: opened.bootstrap.get("secret").unwrap().as_str().unwrap().to_owned(),
                expires_at: opened.bootstrap.get("expiresAt").unwrap().as_str().unwrap().to_owned(),
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(view.id, "host_tls");
    assert_eq!(saved.lock().unwrap().len(), 1);
    assert_eq!(view.state, aiden_peer::PeerConnectionState::Connected);
    let issued_first = issued_caps.lock().unwrap()[0].clone();
    for cap in ["host:events", "runs:observe", "runs:control"] {
        assert!(issued_first.iter().any(|c| c == cap), "missing {cap}");
    }
    registry.close();

    // Pin mismatch fails before any HTTP request
    let before_rejected_pin = received_requests.load(Ordering::SeqCst);
    let bad_pin = PeerTransport::new(PeerTrust {
        server_spki_sha256: format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([0u8; 32])),
        ..trust.clone()
    })
    .unwrap();
    let err = bad_pin
        .json(PeerRequest { path: "/server".to_owned(), credential: Some("a".repeat(43)), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::IdentityChanged);
    assert_eq!(err.identity_source, Some(PeerIdentityErrorSource::Tls));
    assert_eq!(err.failure, Some(PeerConnectionFailure::Tls));
    assert_eq!(err.retryable_identity, None);
    assert_eq!(received_requests.load(Ordering::SeqCst), before_rejected_pin);

    // Hostname mismatch in TLS also carries "tls" provenance without sending HTTP bytes
    let loopback_lookup: LookupFn =
        Arc::new(|_, _| Ok(vec![LookupAddress { address: "127.0.0.1".to_owned(), family: 4 }]));
    let wrong_host = PeerTransport::with_lookup(
        PeerTrust { endpoint: format!("https://unexpected-host.local:{port}/api/aiden/v1"), ..trust.clone() },
        loopback_lookup,
    )
    .unwrap();
    let err = wrong_host
        .json(PeerRequest {
            method: Some("POST".to_owned()),
            path: "/upload".to_owned(),
            credential: Some("a".repeat(43)),
            body: Some(json!({ "secret": "never-sent" })),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::IdentityChanged);
    assert_eq!(err.identity_source, Some(PeerIdentityErrorSource::Tls));
    assert_eq!(err.failure, Some(PeerConnectionFailure::Tls));
    assert_eq!(received_requests.load(Ordering::SeqCst), before_rejected_pin);

    // 403 capability_denied vs credential_revoked
    let err = client
        .json(PeerRequest { path: "/denied".to_owned(), credential: Some("a".repeat(43)), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::RequestFailed);
    assert_eq!(err.status, Some(403));
    assert_eq!(err.remote.as_ref().map(|r| r.code.as_str()), Some("capability_denied"));

    let err = client
        .json(PeerRequest { path: "/revoked".to_owned(), credential: Some("a".repeat(43)), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::AuthenticationRequired);
    assert_eq!(err.remote.as_ref().map(|r| r.code.as_str()), Some("credential_revoked"));

    // A response cut off mid-body is a failure, never a short answer (main #1112).
    let err = client.json(PeerRequest { path: "/truncated-error".to_owned(), ..Default::default() }).await.unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::RequestFailed);
    assert_eq!(err.status, Some(503));
    assert!(err.remote.is_none());
    let err = client.json(PeerRequest { path: "/truncated-json".to_owned(), ..Default::default() }).await.unwrap_err();
    assert_eq!(err.code, PeerTransportErrorCode::Unavailable);

    // SSE resume + onOpen ordering
    let resumed = Arc::new(Mutex::new(Vec::<String>::new()));
    let opened_at = Arc::new(Mutex::new(Vec::<isize>::new()));
    let resumed_c = resumed.clone();
    let opened_c = opened_at.clone();
    let end = client
        .events(
            PeerRequest {
                path: "/resume".to_owned(),
                last_event_id: Some("epoch_1:41".to_owned()),
                on_open: Some(Arc::new(move || {
                    opened_c.lock().unwrap().push(resumed_c.lock().unwrap().len() as isize);
                })),
                ..Default::default()
            },
            |f| resumed.lock().unwrap().push(f.to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(end.reason, PeerStreamEndReason::Eof);
    assert_eq!(*resumed.lock().unwrap(), vec!["data: epoch_1:41".to_owned()]);
    assert_eq!(*opened_at.lock().unwrap(), vec![0]);

    let opened_c = opened_at.clone();
    assert!(
        client
            .events(
                PeerRequest {
                    path: "/denied".to_owned(),
                    on_open: Some(Arc::new(move || opened_c.lock().unwrap().push(-1))),
                    ..Default::default()
                },
                |_| {},
            )
            .await
            .is_err()
    );
    assert_eq!(*opened_at.lock().unwrap(), vec![0]);

    assert!(
        client
            .events(
                PeerRequest {
                    path: "/resume".to_owned(),
                    last_event_id: Some("bad\nid".to_owned()),
                    ..Default::default()
                },
                |_| {},
            )
            .await
            .is_err()
    );

    assert!(
        client
            .json(PeerRequest { path: "/redirect".to_owned(), credential: Some("a".repeat(43)), ..Default::default() })
            .await
            .is_err()
    );
    assert_eq!(redirected.load(Ordering::SeqCst), 0);
    assert!(client.json(PeerRequest { path: "/large".to_owned(), ..Default::default() }).await.is_err());

    // Upload ceiling
    let upload = json!({ "data": "a".repeat(2 * 1_048_576) });
    let err = client
        .json(PeerRequest {
            method: Some("POST".to_owned()),
            path: "/upload".to_owned(),
            body: Some(upload.clone()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(err.message.to_lowercase().contains("large"), "got: {}", err.message);

    let accepted = client
        .json(PeerRequest {
            method: Some("POST".to_owned()),
            path: "/upload".to_owned(),
            body: Some(upload.clone()),
            max_body_bytes: Some(MAX_PEER_UPLOAD_BYTES),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(accepted.get("received").and_then(Value::as_i64), Some(aiden_json::to_string(&upload).len() as i64));
    let err = client
        .json(PeerRequest {
            method: Some("POST".to_owned()),
            path: "/upload".to_owned(),
            body: Some(json!({ "data": "a".repeat(MAX_PEER_UPLOAD_BYTES) })),
            max_body_bytes: Some(usize::MAX),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(err.message.to_lowercase().contains("large"), "got: {}", err.message);

    // Chunked SSE with comment
    let mut frames = Vec::new();
    client
        .events(PeerRequest { path: "/events".to_owned(), ..Default::default() }, |f| frames.push(f.to_owned()))
        .await
        .unwrap();
    assert_eq!(
        frames,
        vec![
            r#"id: 1
data: {"text":"hello"}"#
        ]
    );

    // Session cap: connect with real clock, then pause before advancing virtual time
    let (frame_tx, mut frame_rx) = mpsc::unbounded_channel::<()>();
    let live_client = PeerTransport::new(trust.clone()).unwrap();
    let live_handle = tokio::spawn(async move {
        live_client
            .events(PeerRequest { path: "/live".to_owned(), ..Default::default() }, move |_| {
                let _ignored = frame_tx.send(());
            })
            .await
    });
    frame_rx.recv().await.unwrap();
    for _ in 0..14 {
        tokio::time::pause();
        tokio::time::advance(Duration::from_millis(20_000)).await;
        tokio::time::resume();
        let tx = live_tx_slot.lock().unwrap().clone().unwrap();
        let _ignored = tx.send(Some("data: pulse\n\n".to_owned()));
        frame_rx.recv().await.unwrap();
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(25_000)).await;
    let end = live_handle.await.unwrap().unwrap();
    assert_eq!(end.reason, PeerStreamEndReason::Capped);
    tokio::time::resume();

    // Stalled partial frame times out after 30s
    let (frame_tx, mut frame_rx) = mpsc::unbounded_channel::<()>();
    let stalled_client = PeerTransport::new(trust.clone()).unwrap();
    let stalled_handle = tokio::spawn(async move {
        stalled_client
            .events(PeerRequest { path: "/live".to_owned(), ..Default::default() }, move |_| {
                let _ignored = frame_tx.send(());
            })
            .await
    });
    frame_rx.recv().await.unwrap();
    tokio::time::pause();
    let tx = live_tx_slot.lock().unwrap().clone().unwrap();
    let _ignored = tx.send(Some("data: partial".to_owned()));
    tokio::time::advance(Duration::from_millis(30_000)).await;
    let err = stalled_handle.await.unwrap().unwrap_err();
    assert_eq!(err.failure, Some(PeerConnectionFailure::Timeout));
    tokio::time::resume();

    // Slow open does not eat into quiet time before first frame
    let slow_opened = Arc::new(tokio::sync::Notify::new());
    let slow_opened_c = slow_opened.clone();
    let (frame_tx, mut frame_rx) = mpsc::unbounded_channel::<()>();
    let slow_client = PeerTransport::new(trust.clone()).unwrap();
    let slow_handle = tokio::spawn(async move {
        slow_client
            .events(
                PeerRequest {
                    path: "/slow-open".to_owned(),
                    on_open: Some(Arc::new(move || slow_opened_c.notify_waiters())),
                    ..Default::default()
                },
                move |_| {
                    let _ignored = frame_tx.send(());
                },
            )
            .await
    });
    slow_arrived.notified().await;
    // Paused time jumps to the next timer whenever the runtime waits on the real socket, which can
    // end the quiet period before the bytes arrive. It never does while a blocking task runs.
    let (steady, held) = std::sync::mpsc::channel::<()>();
    let holding = tokio::task::spawn_blocking(move || held.recv().is_ok());
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(25_000)).await;
    let tx = slow_tx_slot.lock().unwrap().clone().unwrap();
    let _ignored =
        tx.send(Some("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n".to_owned()));
    slow_opened.notified().await;
    tokio::time::advance(Duration::from_millis(20_000)).await;
    let _ignored = tx.send(Some("data: first\n\n".to_owned()));
    frame_rx.recv().await.unwrap();
    let _ignored = tx.send(None);
    tokio::time::resume();
    drop(steady);
    holding.await.unwrap();
    let end = slow_handle.await.unwrap().unwrap();
    assert_eq!(end.reason, PeerStreamEndReason::Eof);

    stop.cancel();
    let _ignored = server_task.await;
}

/// ts: SSE one-byte trickles and heartbeat floods have bounded work and size
#[test]
fn sse_one_byte_trickles_and_heartbeat_floods_have_bounded_work_and_size() {
    let mut parser = PeerEventFrames::new();
    for _ in 0..1_048_576 {
        parser.push(b"a", &mut |_| {}, &mut || {}).unwrap();
    }
    let err = parser.push(b"aaaaa", &mut |_| {}, &mut || {}).unwrap_err();
    assert!(err.to_lowercase().contains("large"), "got: {err}");

    let mut flood = PeerEventFrames::new();
    let mut boundaries = 0usize;
    let payload = ": ping\n\n".repeat(16_385);
    let res = flood.push(payload.as_bytes(), &mut |_| panic!("Heartbeat emitted"), &mut || boundaries += 1);
    assert!(res.is_err());
    assert_eq!(boundaries, 16_384);

    let mut feed = PeerEventFrames::new();
    let committed = format!("id: e:1\ndata: {}\n\n", "x".repeat(1_000)).repeat(1_024);
    let mut delivered = 0usize;
    for _ in 0..24 {
        feed.push(committed.as_bytes(), &mut |_| delivered += 1, &mut || {}).unwrap();
    }
    assert_eq!(delivered, 24 * 1_024);

    let mut uncommitted = PeerEventFrames::new();
    let uncomm = format!("data: {}\n\n", "x".repeat(1_000)).repeat(17 * 1_024);
    assert!(uncommitted.push(uncomm.as_bytes(), &mut |_| {}, &mut || {}).is_err());

    let mut split = PeerEventFrames::new();
    let mut frames = Vec::new();
    for &byte in "data: ☃\r\n\r\n".as_bytes() {
        split.push(&[byte], &mut |f| frames.push(f.to_owned()), &mut || {}).unwrap();
    }
    split.end().unwrap();
    assert_eq!(frames, vec!["data: ☃".to_owned()]);
}

/// `botSessions: { supportsAttachments, uploadAttachment }` over the real attachment store; the
/// other session routes are not part of the case.
struct StoredBotUploads(AttachmentStore);

type Answer<'a> = BoxFut<'a, HostResult<Value>>;

fn unused<'a, T>() -> BoxFut<'a, HostResult<T>> {
    Box::pin(async { Err(aiden_remote_server::http::endpoint_unavailable()) })
}

impl RemoteBotSessionHost for StoredBotUploads {
    fn session<'a>(&'a self, _bot: &'a str, _audience: BotSessionAudience) -> Answer<'a> {
        unused()
    }
    fn open_events<'a>(
        &'a self,
        _device: &'a str,
        _bot: &'a str,
        _audience: BotSessionAudience,
        _last_event_id: Option<&'a str>,
        _admit: &'a (dyn Fn() -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Box<dyn SseCursor>>> {
        unused()
    }
    fn send<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str, _: &'a Value, _: bool) -> Answer<'a> {
        unused()
    }
    fn resume<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str, _: &'a Value, _: bool, _: bool) -> Answer<'a> {
        unused()
    }
    fn dismiss<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str, _: &'a Value, _: bool) -> Answer<'a> {
        unused()
    }
    fn stop<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str, _: &'a Value, _: bool) -> Answer<'a> {
        unused()
    }
    fn answer_question<'a>(
        &'a self,
        _device: &'a str,
        _bot: &'a str,
        _wait: &'a str,
        _key: &'a str,
        _body: &'a Value,
        _handoffs: bool,
    ) -> Answer<'a> {
        unused()
    }
    fn owns_approval(&self, _approval_id: &str) -> bool {
        false
    }
    fn respond_approval<'a>(
        &'a self,
        _device: &'a str,
        _approval: &'a str,
        _decision: &'a str,
        _key: &'a str,
        _scope: Option<&'a str>,
        _allowed: bool,
    ) -> Answer<'a> {
        unused()
    }
    fn supports_attachments(&self) -> bool {
        true
    }
    fn upload_attachment<'a>(&'a self, device_id: &'a str, bot_id: &'a str, body: &'a Value) -> Answer<'a> {
        Box::pin(async move { self.0.upload(device_id, &format!("bot:{bot_id}"), body) })
    }
}

/// ts: a Mac holding attachments:raw sends a picture to a real host as its own bytes, and anything else as JSON
#[tokio::test]
async fn a_mac_holding_attachments_raw_sends_a_picture_to_a_real_host_as_its_own_bytes_and_anything_else_as_json() {
    // 1x1 PNG bytes
    let png: Vec<u8> = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00,
        0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x02, 0x02, 0x01,
        0x50, 0xa5, 0xf5, 0x73, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
    .to_vec();
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let picture = json!({
        "operation": "uploadBotAttachment",
        "resourceId": "bot-1",
        "body": { "name": "it's Café (1).png", "mimeType": "image/png", "kind": "image", "data": png_b64 },
    });
    let base_req = peer_operation_request(&picture).unwrap();
    let raw_req = peer_raw_upload_request(&picture, base_req.clone());
    let raw = raw_req.raw_body.as_ref().expect("image/png converts to raw_body");
    assert_eq!(raw.content_type, "image/png");
    assert_eq!(raw.data, png);
    assert!(raw.encoded_name.contains("Caf%C3%A9"));
    assert!(raw_req.body.is_none());

    // A real host whose Bot uploads go to the real attachment store, so its own checks decide.
    let received: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let seen = received.clone();
    let uploads = AttachmentStore::new(AttachmentStoreOptions::default());
    let host = super::support::PeerTestHost::start(super::support::PeerTestHostOptions {
        extensions: Some(aiden_remote_server::router::RouterExtensions {
            bots: RemoteBotsExtensions {
                sessions: Some(Arc::new(StoredBotUploads(uploads))),
                ..RemoteBotsExtensions::default()
            },
            on_request: Some(Arc::new(move |request| {
                let header = |name: &str| request.headers.get(name).unwrap_or_default().to_owned();
                seen.lock().unwrap().push((header("content-type"), header("content-length")));
            })),
            ..Default::default()
        }),
        ..Default::default()
    })
    .await;
    let mut granted = vec![Capability::ServerRead, Capability::BotRead, Capability::BotWrite, Capability::ChatWrite];
    let mut credentials = Vec::new();
    for name in ["Plain Mac", "Raw Mac"] {
        let issued = host
            .devices
            .issue_device(IssueDeviceInput {
                name: name.into(),
                device_type: Some(DeviceType::Mac),
                capabilities: Some(granted.clone()),
                accepts_bot_capabilities: true,
                accepts_progress_capabilities: false,
                client_version: "0.60.0".into(),
                authorize_commit: None,
            })
            .await
            .unwrap();
        credentials.push(issued.credential);
        granted.push(Capability::AttachmentsRaw);
    }
    let transport = PeerTransport::new(PeerTrust {
        endpoint: host.lan_endpoint.clone(),
        server_spki_sha256: host.server_spki_sha256(),
        ca_certificate_der_base64: Some(host.ca_der_base64.clone()),
    })
    .unwrap();
    let send = async |request: &PeerRequest, credential: &str| {
        transport.json(PeerRequest { credential: Some(credential.to_owned()), ..request.clone() }).await
    };
    let last = || received.lock().unwrap().last().cloned().unwrap();

    // The JSON envelope works for every host.
    let via_json = send(&base_req, &credentials[0]).await.unwrap();
    assert_eq!(via_json.get("name"), Some(&json!("it's Café (1).png")));
    assert_eq!(last().0, "application/json");

    // Raw bytes from a Mac without the grant are refused, never quietly taken.
    let refused = send(&raw_req, &credentials[0]).await.unwrap_err();
    assert_eq!(refused.status, Some(403));

    let via_raw = send(&raw_req, &credentials[1]).await.unwrap();
    assert_eq!(via_raw.get("name"), Some(&json!("it's Café (1).png")), "the name survives percent-encoding");
    assert_eq!(via_raw.get("size"), Some(&json!(png.len())));
    assert_eq!(last(), ("image/png".to_owned(), png.len().to_string()), "the picture's own bytes, no base64");
    assert!(png.len() < aiden_json::to_string(picture.get("body").unwrap()).len());

    // Text, GIF, and non-upload operations stay JSON
    let text = json!({
        "operation": "uploadBotAttachment",
        "resourceId": "bot-1",
        "body": { "name": "a.txt", "mimeType": "text/plain", "kind": "text", "text": "hi" },
    });
    assert!(peer_raw_upload_request(&text, peer_operation_request(&text).unwrap()).raw_body.is_none());

    let gif = json!({
        "operation": "uploadBotAttachment",
        "resourceId": "bot-1",
        "body": { "name": "a.gif", "mimeType": "image/gif", "kind": "image", "data": png_b64 },
    });
    assert!(peer_raw_upload_request(&gif, peer_operation_request(&gif).unwrap()).raw_body.is_none());
    // A name that cannot be percent-encoded (a lone surrogate) keeps the envelope instead of failing the call.
    // `aiden_json` keeps a lone `\uD800` exactly as `JSON.parse` does (the IPC payload's own parser).
    let unpaired = aiden_json::parse(&format!(
        r#"{{"operation":"uploadBotAttachment","resourceId":"bot-1","body":{{"name":"\uD800.png","mimeType":"image/png","kind":"image","data":"{png_b64}"}}}}"#
    ))
    .expect("the IPC parser keeps a lone surrogate");
    let unpaired_request = peer_operation_request(&unpaired).unwrap();
    assert!(peer_raw_upload_request(&unpaired, unpaired_request).raw_body.is_none());

    let send2 = json!({
        "operation": "send",
        "resourceId": "chat_1",
        "idempotencyKey": "k".repeat(16),
        "body": { "text": "hi" },
    });
    let send_req = peer_operation_request(&send2).unwrap();
    let send_raw = peer_raw_upload_request(&send2, send_req.clone());
    assert_eq!(send_raw.path, send_req.path);
    assert!(send_raw.raw_body.is_none());
}

/// ts: pairing tolerates bounded skew but rejects nonsense expiry
#[test]
fn pairing_tolerates_bounded_skew_but_rejects_nonsense_expiry() {
    let now = now_ms();
    let iso = |ms: i64| {
        let dt = time::OffsetDateTime::from_unix_timestamp_nanos((ms as i128) * 1_000_000).unwrap();
        dt.format(&time::format_description::well_known::Rfc3339).unwrap()
    };
    for delta in [-120_000, 0, 300_000, 420_000] {
        assert_peer_pairing_expiry(&iso(now + delta), now).unwrap();
    }
    for delta in [-120_001, 420_001] {
        assert!(assert_peer_pairing_expiry(&iso(now + delta), now).is_err());
    }
    assert!(assert_peer_pairing_expiry("nonsense", now).is_err());
}

/// ts: every exposed operation rejects malformed DTOs and preserves legitimate content
#[test]
fn every_exposed_operation_rejects_malformed_dtos_and_preserves_legitimate_content() {
    let operations = [
        "server",
        "summaries",
        "workspaces",
        "models",
        "chat",
        "roots",
        "children",
        "stream",
        "approval",
        "files",
        "file",
        "git",
        "createChat",
        "send",
        "renameChat",
        "deleteChat",
        "cancel",
        "respondApproval",
        "selectFolder",
        "createWorkspace",
    ];
    for op in operations {
        assert!(
            peer_operation_result(&json!({ "operation": op }), Some(json!({}))).is_err(),
            "expected {op} to reject empty object"
        );
    }
    let models = json!({
        "providers": [],
        "defaults": { "secret": "model-id", "headers": "another-model" },
    });
    assert_eq!(peer_operation_result(&json!({ "operation": "models" }), Some(models.clone())).unwrap(), Some(models));
    assert_eq!(
        peer_operation_result(&json!({ "operation": "approval" }), Some(json!({ "approval": null }))).unwrap(),
        Some(json!({ "approval": null }))
    );
    assert!(
        peer_operation_result(
            &json!({ "operation": "approval" }),
            Some(json!({ "approval": null, "credential": "private" }))
        )
        .is_err()
    );
    assert_eq!(peer_operation_result(&json!({ "operation": "deleteChat" }), None).unwrap(), None);
}

/// ts: a host's own explanation reaches this Mac, so a refused request says what to do
#[test]
fn a_hosts_own_explanation_reaches_this_mac_so_a_refused_request_says_what_to_do() {
    let env = |code: &str, msg: &str| aiden_json::to_string(&json!({ "error": { "code": code, "message": msg } }));
    let refused = peer_status_error(400, parse_peer_error_envelope(&env("invalid_request", LEGACY_BOT_TURN_MESSAGE)));
    assert_eq!(refused.code, PeerTransportErrorCode::RequestFailed);
    assert_eq!(refused.message, LEGACY_BOT_TURN_MESSAGE);

    let sanitized = peer_status_error(404, parse_peer_error_envelope(&env("not_found", "Gone.\u{0007}\n\u{202e}evil")));
    assert_eq!(sanitized.message, "Gone. evil", "control and direction characters never reach the toast");

    let too_long = peer_status_error(400, parse_peer_error_envelope(&env("invalid_request", &"x".repeat(301))));
    assert_eq!(too_long.message, "The other device could not complete this request.");

    let unauth = peer_status_error(401, parse_peer_error_envelope(&env("unauthorized", "Bearer token expired")));
    assert_eq!(unauth.message, "Pair this device again to reconnect.", "a lost pairing keeps this Mac's own advice");
}

/// ts: transport diagnoses fixed OS codes without forwarding error text
#[test]
fn transport_diagnoses_fixed_os_codes_without_forwarding_error_text() {
    for (code, expected) in [
        ("ECONNREFUSED", PeerConnectionFailure::Refused),
        ("EAI_AGAIN", PeerConnectionFailure::Dns),
        ("ETIMEDOUT", PeerConnectionFailure::Timeout),
        ("EHOSTUNREACH", PeerConnectionFailure::Network),
        ("CERT_HAS_EXPIRED", PeerConnectionFailure::Tls),
        ("ERR_AIDEN_PEER_IDENTITY", PeerConnectionFailure::Tls),
        ("UNABLE_TO_VERIFY_LEAF_SIGNATURE", PeerConnectionFailure::Tls),
        ("SELF_SIGNED_CERT_IN_CHAIN", PeerConnectionFailure::Tls),
        ("ERR_TLS_CERT_ALTNAME_INVALID", PeerConnectionFailure::Tls),
        ("ECONNRESET", PeerConnectionFailure::Unreachable),
    ] {
        assert_eq!(peer_connection_failure(Some(code)), expected, "{code}");
    }
    assert_eq!(peer_connection_failure(None), PeerConnectionFailure::Unreachable);
}
