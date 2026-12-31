//! Behavioral tests for B-27 peer client resilience (`#1151` + `#1160`) and B-35 peer delta
//! settlement consumption (`#1165`):
//! - JSON gzip negotiation + streaming bounded inflation (gzip bomb protection)
//! - Conditional GET ETag cache (LRU, byte cap, credential scope, invalidation)
//! - Bot SSE `Last-Event-ID` replay & stream failure surfacing
//! - Host feed local retry isolation (retry budget + stable-open reset)
//! - Wake-probe SSE stream liveness recycling
//! - Shared route-check backoff & failed switch cooldown
//! - Remote -> Peer constant-size delta settlement `done` event consumption
//!
//! port-of: main/services/peer-transport.test.ts

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_peer::route_policy::{
    PEER_ROUTE_CHECK_FLOOR_MS, PEER_ROUTE_CHECK_INITIAL_MS, PEER_ROUTE_CHECK_MAX_MS, PEER_ROUTE_SWITCH_COOLDOWN_MS,
};
use aiden_peer::transport::PeerStreamEndReason;
use aiden_peer::{
    MAX_ERROR_BYTES, MAX_JSON_BYTES, PEER_BOT_SESSION_CHANNEL, PEER_GET_CACHE_MAX_BYTES_PER_HOST,
    PEER_GET_CACHE_MAX_ENTRIES_PER_HOST, PEER_STREAM_LIVENESS_LAN_GRACE_MS, PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS,
    PeerBotSessionConnection, PeerBotSessionStreamState, PeerBotSessionStreams, PeerBotSessionStreamsOptions,
    PeerClient, PeerGetEtagCache, PeerGetEtagCacheOptions, PeerHostRegistry, PeerHostRegistryOptions, PeerHostStorage,
    PeerJsonResponse, PeerPlatform, PeerRegistryRequestOptions, PeerRegistryResponse, PeerRequest, PeerRouteKind,
    PeerRoutePolicy, PeerStreamLiveness, PeerTransport, PeerTransportError, PeerTransportErrorCode, PeerTrust,
    StoredPeerHost, TokioRunTimers, peer_stream_liveness_grace_ms,
};
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity, parse_certificate_pem};
use async_trait::async_trait;
use base64::Engine as _;
use flate2::Compression;
use flate2::write::GzEncoder;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    drop(enc.write_all(raw));
    enc.finish().unwrap_or_default()
}

fn req(path: &str) -> PeerRequest {
    PeerRequest { path: path.to_owned(), credential: Some("c".repeat(43)), ..PeerRequest::default() }
}

struct CapturedHttpRequest {
    path: String,
    headers: HashMap<String, String>,
}

struct RawHttpReply {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct RawTlsHarness {
    trust: PeerTrust,
    stop: CancellationToken,
    requests: Arc<Mutex<Vec<CapturedHttpRequest>>>,
    _dir: tempfile::TempDir,
}

impl Drop for RawTlsHarness {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn start_raw_tls_server<F>(handler: F) -> Result<RawTlsHarness, String>
where
    F: Fn(&CapturedHttpRequest) -> RawHttpReply + Send + Sync + 'static,
{
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let hosts = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
    let now_ms = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let identity =
        load_or_create_tls_identity(&TlsIdentityOptions::new(dir.path(), &hosts, now_ms)).map_err(|e| e.to_string())?;
    let ca_parsed = parse_certificate_pem(&identity.ca_certificate, "ca certificate").map_err(|e| e.to_string())?;
    let ca_b64 = base64::engine::general_purpose::STANDARD.encode(&ca_parsed.der);
    let acceptor = TlsAcceptor::from(aiden_remote_tls::server_config(&identity).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let stop = CancellationToken::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);

    let srv_stop = stop.clone();
    let srv_reqs = Arc::clone(&requests);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = srv_stop.cancelled() => break,
                res = listener.accept() => {
                    let Ok((stream, _)) = res else { break };
                    let acceptor = acceptor.clone();
                    let reqs = Arc::clone(&srv_reqs);
                    let handler = Arc::clone(&handler);
                    tokio::spawn(async move {
                        let Ok(tls) = acceptor.accept(stream).await else { return };
                        let mut reader = BufReader::new(tls);
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let mut parts = req_line.split_whitespace();
                        let _method = parts.next().unwrap_or("GET");
                        let path = parts.next().unwrap_or("/").to_owned();
                        let mut headers = HashMap::new();
                        let mut content_len = 0usize;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                                break;
                            }
                            let trimmed = line.trim_end_matches(['\r', '\n']);
                            if trimmed.is_empty() {
                                break;
                            }
                            if let Some((k, v)) = trimmed.split_once(':') {
                                let key = k.trim().to_ascii_lowercase();
                                let val = v.trim().to_owned();
                                if key == "content-length" {
                                    content_len = val.parse().unwrap_or(0);
                                }
                                headers.insert(key, val);
                            }
                        }
                        if content_len > 0 {
                            let mut drain = vec![0u8; content_len];
                            drop(reader.read_exact(&mut drain).await);
                        }
                        let captured = CapturedHttpRequest { path, headers };
                        let reply = handler(&captured);
                        lock(&reqs).push(captured);

                        let mut tls = reader.into_inner();
                        let mut head = format!("HTTP/1.1 {} {}\r\n", reply.status, reply.reason);
                        let mut has_len = false;
                        for (k, v) in &reply.headers {
                            if k.eq_ignore_ascii_case("content-length") {
                                has_len = true;
                            }
                            head.push_str(&format!("{k}: {v}\r\n"));
                        }
                        if !has_len && reply.status != 304 && reply.status != 204 {
                            head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
                        }
                        head.push_str("Connection: close\r\n\r\n");
                        drop(tls.write_all(head.as_bytes()).await);
                        if !reply.body.is_empty() {
                            drop(tls.write_all(&reply.body).await);
                        }
                        drop(tls.flush().await);
                        drop(tls.shutdown().await);
                    });
                }
            }
        }
    });

    Ok(RawTlsHarness {
        trust: PeerTrust {
            endpoint: format!("https://127.0.0.1:{port}/api/aiden/v1"),
            server_spki_sha256: identity.server_spki_sha256,
            ca_certificate_der_base64: Some(ca_b64),
        },
        stop,
        requests,
        _dir: dir,
    })
}

#[test]
fn route_policy_enforces_backoff_probe_floor_switch_cooldown_and_wake_reset() {
    let mut now = 100_000_i64;
    let policy = PeerRoutePolicy::new();

    assert_eq!(policy.next_check_delay_ms("h1", now, |d| d), PEER_ROUTE_CHECK_INITIAL_MS);
    assert!(policy.can_probe("h1", now));

    policy.record_probe_start("h1", now);
    policy.record_unreachable("h1");
    assert!(!policy.can_probe("h1", now), "probe floor suppresses immediate retry");
    assert_eq!(policy.next_check_delay_ms("h1", now, |d| d), PEER_ROUTE_CHECK_INITIAL_MS * 2);

    now += PEER_ROUTE_CHECK_FLOOR_MS as i64;
    assert!(policy.can_probe("h1", now), "allowed once 30s floor elapses");

    for _ in 0..10 {
        policy.record_unreachable("h1");
    }
    assert_eq!(policy.next_check_delay_ms("h1", now, |d| d), PEER_ROUTE_CHECK_MAX_MS);

    // Failed LAN switch landing back on Tailscale enforces the 5-minute cooldown.
    policy.record_switch_attempt("h1");
    policy.record_connected_route("h1", Some(PeerRouteKind::Tailscale), now);
    assert!(policy.is_cooling_down("h1", now));
    assert!(!policy.can_probe("h1", now), "cooldown blocks immediate LAN probe");
    assert_eq!(policy.next_check_delay_ms("h1", now, |d| d), PEER_ROUTE_SWITCH_COOLDOWN_MS);

    // Wake resets backoff, but never bypasses an active failed-switch cooldown.
    policy.record_unreachable("h1");
    policy.reset_backoff("h1");
    assert!(!policy.can_probe("h1", now), "wake must not bypass switch cooldown");
    assert_eq!(policy.next_check_delay_ms("h1", now, |d| d), PEER_ROUTE_SWITCH_COOLDOWN_MS);

    now += PEER_ROUTE_SWITCH_COOLDOWN_MS as i64;
    assert!(!policy.is_cooling_down("h1", now));
    assert!(policy.can_probe("h1", now));
    assert_eq!(policy.next_check_delay_ms("h1", now, |d| d), PEER_ROUTE_CHECK_INITIAL_MS);

    // Successful LAN connect clears cooldown and backoff.
    policy.record_switch_attempt("h1");
    policy.record_connected_route("h1", Some(PeerRouteKind::Tailscale), now);
    assert!(policy.is_cooling_down("h1", now));
    policy.record_connected_route("h1", Some(PeerRouteKind::Lan), now);
    assert!(!policy.is_cooling_down("h1", now));
    assert_eq!(policy.next_check_delay_ms("h1", now, |d| d), PEER_ROUTE_CHECK_INITIAL_MS);
}

#[tokio::test]
async fn stream_liveness_recycles_only_silent_streams_after_grace_and_isolates_siblings() {
    assert_eq!(peer_stream_liveness_grace_ms(Some(PeerRouteKind::Lan)), PEER_STREAM_LIVENESS_LAN_GRACE_MS);
    assert_eq!(peer_stream_liveness_grace_ms(Some(PeerRouteKind::Tailscale)), PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS);

    let liveness = PeerStreamLiveness::new(Arc::new(TokioRunTimers::default()));

    let active_recycled = Arc::new(AtomicUsize::new(0));
    let silent_recycled = Arc::new(AtomicUsize::new(0));
    let guarded_recycled = Arc::new(AtomicUsize::new(0));
    let silent_notify = Arc::new(Notify::new());

    let a_flag = Arc::clone(&active_recycled);
    let s_flag = Arc::clone(&silent_recycled);
    let s_notify = Arc::clone(&silent_notify);
    let g_flag = Arc::clone(&guarded_recycled);

    let active_handle = liveness.register(
        "h1",
        Arc::new(move || {
            a_flag.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let _silent_handle = liveness.register(
        "h1",
        Arc::new(move || {
            s_flag.fetch_add(1, Ordering::SeqCst);
            s_notify.notify_one();
        }),
    );
    let _guarded_handle = liveness.register(
        "h2",
        Arc::new(move || {
            g_flag.fetch_add(1, Ordering::SeqCst);
        }),
    );

    liveness.check_host("h1", 30, None);
    liveness.check_host("h2", 20, Some(Arc::new(|| false)));

    active_handle.record_activity();

    tokio::time::timeout(Duration::from_secs(2), silent_notify.notified())
        .await
        .expect("silent stream should be recycled after grace");
    tokio::time::sleep(Duration::from_millis(35)).await;

    assert_eq!(silent_recycled.load(Ordering::SeqCst), 1);
    assert_eq!(active_recycled.load(Ordering::SeqCst), 0, "active stream must not be recycled");
    assert_eq!(guarded_recycled.load(Ordering::SeqCst), 0, "should_recycle=false must not recycle");
    liveness.close();
}

/// ts: PeerGetEtagCache enforces per-host isolation, LRU count/byte caps, and safe cloning
#[test]
fn etag_cache_enforces_lru_byte_cap_and_credential_scope_isolation() {
    let mut cache =
        PeerGetEtagCache::with_options(PeerGetEtagCacheOptions { max_entries_per_host: 2, max_bytes_per_host: 64 });

    cache.set("h1", "dev_a", "/chats", "\"e1\"".to_owned(), json!({"a": 1}), None);
    cache.set("h1", "dev_a", "/bots", "\"e2\"".to_owned(), json!({"b": 2}), None);
    assert_eq!(cache.get("h1", "dev_a", "/chats").expect("hit").etag, "\"e1\"");

    // Different credential scope (re-pair / different deviceId) never hits prior scope and evicts it.
    assert!(cache.get("h1", "dev_b", "/chats").is_none());

    // Re-insert /chats so LRU holds [/bots, /chats], then touch /bots and insert /runs -> evicts /chats.
    cache.set("h1", "dev_a", "/chats", "\"e1\"".to_owned(), json!({"a": 1}), None);
    assert!(cache.get("h1", "dev_a", "/bots").is_some());
    cache.set("h1", "dev_a", "/runs", "\"e3\"".to_owned(), json!({"c": 3}), None);
    assert!(cache.get("h1", "dev_a", "/chats").is_none());
    assert!(cache.get("h1", "dev_a", "/bots").is_some());
    assert!(cache.get("h1", "dev_a", "/runs").is_some());

    // Oversized body is rejected and evicts any prior entry for that key.
    let big = json!({ "pad": "x".repeat(120) });
    cache.set("h1", "dev_a", "/bots", "\"e_big\"".to_owned(), big, None);
    assert!(cache.get("h1", "dev_a", "/bots").is_none());

    cache.clear_host("h1");
    assert!(cache.get("h1", "dev_a", "/runs").is_none());

    let defaults = PeerGetEtagCacheOptions::default();
    assert_eq!(defaults.max_entries_per_host, PEER_GET_CACHE_MAX_ENTRIES_PER_HOST);
    assert_eq!(defaults.max_bytes_per_host, PEER_GET_CACHE_MAX_BYTES_PER_HOST);
}

/// ts: PeerTransport negotiates gzip on JSON, enforces decompressed byte caps, and supports If-None-Match / 304
#[tokio::test]
async fn transport_negotiates_gzip_blocks_gzip_bombs_handles_304_and_marks_sse_heartbeats() {
    let bomb_gz = Arc::new(gzip_bytes(&vec![b'a'; MAX_JSON_BYTES + 4096]));
    let err_bomb_gz = Arc::new(gzip_bytes(&vec![b'e'; MAX_ERROR_BYTES + 2048]));
    let ok_gz = Arc::new(gzip_bytes(br#"{"ok":true,"items":[1,2,3]}"#));
    let err_gz = Arc::new(gzip_bytes(br#"{"error":{"code":"rate_limited","message":"Slow down"}}"#));

    let bomb_gz_c = Arc::clone(&bomb_gz);
    let err_bomb_gz_c = Arc::clone(&err_bomb_gz);
    let ok_gz_c = Arc::clone(&ok_gz);
    let err_gz_c = Arc::clone(&err_gz);

    let harness = start_raw_tls_server(move |r| match r.path.as_str() {
        "/api/aiden/v1/gz-ok" => RawHttpReply {
            status: 200,
            reason: "OK",
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Content-Encoding".into(), "gzip".into()),
                ("ETag".into(), "W/\"rev-7\"".into()),
            ],
            body: (*ok_gz_c).clone(),
        },
        "/api/aiden/v1/gz-error" => RawHttpReply {
            status: 429,
            reason: "Too Many Requests",
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Content-Encoding".into(), "x-gzip".into()),
            ],
            body: (*err_gz_c).clone(),
        },
        "/api/aiden/v1/gz-bomb" => RawHttpReply {
            status: 200,
            reason: "OK",
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Content-Encoding".into(), "gzip".into()),
            ],
            body: (*bomb_gz_c).clone(),
        },
        "/api/aiden/v1/gz-err-bomb" => RawHttpReply {
            status: 500,
            reason: "Internal Server Error",
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Content-Encoding".into(), "gzip".into()),
            ],
            body: (*err_bomb_gz_c).clone(),
        },
        "/api/aiden/v1/br-json" => RawHttpReply {
            status: 200,
            reason: "OK",
            headers: vec![("Content-Type".into(), "application/json".into()), ("Content-Encoding".into(), "br".into())],
            body: b"not-supported".to_vec(),
        },
        "/api/aiden/v1/etag" => {
            if r.headers.get("if-none-match").map(String::as_str) == Some("\"v1\"") {
                RawHttpReply {
                    status: 304,
                    reason: "Not Modified",
                    headers: vec![("ETag".into(), "\"v1\"".into())],
                    body: Vec::new(),
                }
            } else {
                RawHttpReply {
                    status: 200,
                    reason: "OK",
                    headers: vec![("Content-Type".into(), "application/json".into()), ("ETag".into(), "\"v1\"".into())],
                    body: br#"{"cached":true}"#.to_vec(),
                }
            }
        }
        "/api/aiden/v1/unsolicited-304" => {
            RawHttpReply { status: 304, reason: "Not Modified", headers: Vec::new(), body: Vec::new() }
        }
        "/api/aiden/v1/binary" => RawHttpReply {
            status: 200,
            reason: "OK",
            headers: vec![("Content-Type".into(), "image/png".into())],
            body: vec![1, 2, 3, 4],
        },
        "/api/aiden/v1/binary-gz" => RawHttpReply {
            status: 200,
            reason: "OK",
            headers: vec![("Content-Type".into(), "image/png".into()), ("Content-Encoding".into(), "gzip".into())],
            body: (*ok_gz_c).clone(),
        },
        "/api/aiden/v1/events" => RawHttpReply {
            status: 200,
            reason: "OK",
            headers: vec![("Content-Type".into(), "text/event-stream".into())],
            body: b": heartbeat\n\ndata: {\"kind\":\"ping\"}\n\n".to_vec(),
        },
        _ => RawHttpReply { status: 404, reason: "Not Found", headers: Vec::new(), body: Vec::new() },
    })
    .await
    .expect("start raw tls server");

    let transport = PeerTransport::new(harness.trust.clone()).expect("transport");

    // 1. JSON sends Accept-Encoding: gzip, inflates gzip body, captures ETag.
    let res = transport.json_response(req("/gz-ok")).await.expect("gz-ok");
    let PeerJsonResponse::Modified { value, etag, .. } = res else { panic!("expected Modified") };
    assert_eq!(etag.as_deref(), Some("W/\"rev-7\""));
    assert_eq!(value, json!({"ok": true, "items": [1, 2, 3]}));

    // 2. Non-2xx x-gzip JSON error envelope is inflated and parsed.
    let err = transport.json(req("/gz-error")).await.expect_err("gz-error");
    assert_eq!(err.code, PeerTransportErrorCode::RequestFailed);
    assert_eq!(err.status, Some(429));
    assert_eq!(err.remote.as_ref().expect("remote error").code, "rate_limited");

    // 3. Gzip bomb on 2xx JSON is rejected by bounded streaming inflation.
    let bomb = transport.json(req("/gz-bomb")).await.expect_err("gz-bomb");
    assert_eq!(bomb.code, PeerTransportErrorCode::InvalidResponse);

    // 4. Gzip bomb on error body is capped cleanly without OOM (returns RequestFailed 500).
    let err_bomb = transport.json(req("/gz-err-bomb")).await.expect_err("gz-err-bomb");
    assert_eq!(err_bomb.code, PeerTransportErrorCode::RequestFailed);
    assert_eq!(err_bomb.status, Some(500));

    // 5. Unsupported Content-Encoding: br on JSON fails with InvalidResponse.
    let br_err = transport.json(req("/br-json")).await.expect_err("br-json");
    assert_eq!(br_err.code, PeerTransportErrorCode::InvalidResponse);

    // 6. Conditional GET sends If-None-Match and returns NotModified on 304.
    let mut cond = req("/etag");
    cond.if_none_match = Some("\"v1\"".to_owned());
    let not_mod = transport.json_response(cond).await.expect("304");
    assert_eq!(not_mod, PeerJsonResponse::NotModified { etag: Some("\"v1\"".to_owned()) });

    // 7. Unsolicited 304 fails with InvalidResponse.
    let bad_304 = transport.json_response(req("/unsolicited-304")).await.expect_err("bad 304");
    assert_eq!(bad_304.code, PeerTransportErrorCode::InvalidResponse);

    // 8. Binary requests send Accept-Encoding: identity and reject compressed replies.
    let bin = transport.binary(req("/binary")).await.expect("binary");
    assert_eq!(bin.data, vec![1, 2, 3, 4]);
    let bin_gz = transport.binary(req("/binary-gz")).await.expect_err("binary-gz");
    assert_eq!(bin_gz.code, PeerTransportErrorCode::InvalidResponse);

    // 9. SSE sends Accept-Encoding: identity and invokes on_activity for both heartbeats and frames.
    let activities = Arc::new(AtomicUsize::new(0));
    let act_c = Arc::clone(&activities);
    let mut sse_req = req("/events");
    sse_req.on_activity = Some(Arc::new(move || {
        act_c.fetch_add(1, Ordering::SeqCst);
    }));
    let frames = Arc::new(Mutex::new(Vec::new()));
    let frames_c = Arc::clone(&frames);
    let end = transport.events(sse_req, move |f| lock(&frames_c).push(f.to_owned())).await.expect("sse");
    assert_eq!(end.reason, PeerStreamEndReason::Eof);
    assert_eq!(lock(&frames).len(), 1);
    assert!(activities.load(Ordering::SeqCst) >= 2, "heartbeat + frame both trigger on_activity");

    let sent = lock(&harness.requests);
    let gz_req = sent.iter().find(|r| r.path == "/api/aiden/v1/gz-ok").expect("gz req");
    assert_eq!(gz_req.headers.get("accept-encoding").map(String::as_str), Some("gzip"));
    let bin_req = sent.iter().find(|r| r.path == "/api/aiden/v1/binary").expect("bin req");
    assert_eq!(bin_req.headers.get("accept-encoding").map(String::as_str), Some("identity"));
    let sse_sent = sent.iter().find(|r| r.path == "/api/aiden/v1/events").expect("sse req");
    assert_eq!(sse_sent.headers.get("accept-encoding").map(String::as_str), Some("identity"));
}

#[derive(Clone)]
struct MemoryStorage(Arc<Mutex<Vec<StoredPeerHost>>>);

#[async_trait]
impl PeerHostStorage for MemoryStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(lock(&self.0).clone())
    }

    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        *lock(&self.0) = hosts;
        Ok(())
    }
}

/// Each request's path and the `If-None-Match` it carried.
type EtagCalls = Arc<Mutex<Vec<(String, Option<String>)>>>;

struct EtagFakeClient {
    calls: EtagCalls,
    etag: Arc<Mutex<String>>,
    payload: Arc<Mutex<Value>>,
}

#[async_trait]
impl PeerClient for EtagFakeClient {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        match self.json_response(input).await? {
            PeerJsonResponse::Modified { value, .. } => Ok(value),
            PeerJsonResponse::NotModified { .. } => {
                Err(PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, Some(304), None, None, None, None))
            }
        }
    }

    fn supports_json_response(&self) -> bool {
        true
    }

    async fn json_response(&self, input: PeerRequest) -> Result<PeerJsonResponse, PeerTransportError> {
        lock(&self.calls).push((input.path.clone(), input.if_none_match.clone()));
        if input.path == "/server" {
            return Ok(PeerJsonResponse::Modified {
                value: json!({
                    "protocolVersion": 1,
                    "instanceId": "host_etag",
                    "displayName": "Studio",
                    "appVersion": "0.73.0",
                    "platform": "mac",
                    "apiRevision": 75,
                    "features": ["host-events-v1", "run-streams-v1"],
                    "capabilities": ["chat:read", "chat:write", "workspace:read"],
                }),
                etag: None,
                bytes: 256,
            });
        }
        let current = lock(&self.etag).clone();
        if input.if_none_match.as_deref() == Some(current.as_str()) {
            return Ok(PeerJsonResponse::NotModified { etag: Some(current) });
        }
        let value = lock(&self.payload).clone();
        let bytes = aiden_json::to_string(&value).len();
        Ok(PeerJsonResponse::Modified { value, etag: Some(current), bytes })
    }

    async fn binary(&self, _input: PeerRequest) -> Result<aiden_peer::PeerBinary, PeerTransportError> {
        unreachable!()
    }

    async fn events(
        &self,
        _input: PeerRequest,
        _on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<aiden_peer::PeerStreamEnd, PeerTransportError> {
        unreachable!()
    }
}

/// ts: PeerHostRegistry caches GET /chats/{id} and /chats/{id}/messages ETags against the real router with 304 and gzip
#[tokio::test]
async fn registry_caches_get_etag_replays_on_304_and_clears_on_close() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let etag = Arc::new(Mutex::new("\"v1\"".to_owned()));
    let payload = Arc::new(Mutex::new(json!({"chats": ["c1"]})));

    let stored = StoredPeerHost {
        id: "host_etag".to_owned(),
        name: "Studio".to_owned(),
        device_id: "dev_1".to_owned(),
        credential: "c".repeat(43),
        enabled: true,
        endpoint: "https://127.0.0.1:4444/api/aiden/v1".to_owned(),
        server_spki_sha256: format!("sha256/{}=", "A".repeat(43)),
        ca_certificate_der_base64: None,
        capabilities: vec!["chat:read".to_owned(), "host:events".to_owned(), "runs:observe".to_owned()],
        features: vec!["host-events-v1".to_owned(), "run-streams-v1".to_owned()],
        routes: None,
        suppressed_routes: None,
    };

    let c_calls = Arc::clone(&calls);
    let c_etag = Arc::clone(&etag);
    let c_payload = Arc::clone(&payload);
    let registry = PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(MemoryStorage(Arc::new(Mutex::new(vec![stored])))),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("local_mac".to_owned()) })),
        client_version: "0.73.0".to_owned(),
        device_name: "Local Mac".to_owned(),
        platform: PeerPlatform::Mac,
        now: None,
        client: Some(Arc::new(move |_| {
            Arc::new(EtagFakeClient {
                calls: Arc::clone(&c_calls),
                etag: Arc::clone(&c_etag),
                payload: Arc::clone(&c_payload),
            }) as Arc<dyn PeerClient>
        })),
        bootstrap: None,
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    });

    drop(registry.connect("host_etag", None).await.expect("connect"));

    let r1 = registry
        .request(
            "host_etag",
            PeerRequest { path: "/chats".to_owned(), ..PeerRequest::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .expect("first GET");
    let PeerRegistryResponse::Json(v1) = r1 else { panic!("expected json") };
    assert_eq!(v1, json!({"chats": ["c1"]}));

    let r2 = registry
        .request(
            "host_etag",
            PeerRequest { path: "/chats".to_owned(), ..PeerRequest::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .expect("second GET");
    let PeerRegistryResponse::Json(v2) = r2 else { panic!("expected json") };
    assert_eq!(v2, json!({"chats": ["c1"]}));

    let log = lock(&calls).clone();
    let chat_calls: Vec<_> = log.into_iter().filter(|(p, _)| p == "/chats").collect();
    assert_eq!(chat_calls.len(), 2);
    assert_eq!(chat_calls[0].1, None);
    assert_eq!(chat_calls[1].1.as_deref(), Some("\"v1\""));

    // Disabling & re-enabling clears ETag cache so next GET omits If-None-Match.
    registry.set_enabled("host_etag", false).await.expect("disable");
    registry.set_enabled("host_etag", true).await.expect("enable");
    drop(registry.connect("host_etag", None).await.expect("reconnect"));
    drop(
        registry
            .request(
                "host_etag",
                PeerRequest { path: "/chats".to_owned(), ..PeerRequest::default() },
                None,
                PeerRegistryRequestOptions::default(),
            )
            .await
            .expect("post-disable GET"),
    );
    let last_inm = lock(&calls).iter().rev().find(|(p, _)| p == "/chats").and_then(|(_, inm)| inm.clone());
    assert_eq!(last_inm, None, "disable/reconnect must clear cached ETag");
    registry.close();
}

struct FakeBotSessionConn(CancellationToken);

impl PeerBotSessionConnection for FakeBotSessionConn {
    fn token(&self) -> CancellationToken {
        self.0.clone()
    }
    fn current(&self) -> bool {
        !self.0.is_cancelled()
    }
    fn fail(&self, _error: &PeerTransportError) -> bool {
        false
    }
}

#[tokio::test]
async fn bot_session_stream_replays_last_event_id_and_surfaces_stream_failures() {
    let seen_headers: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let broadcasts: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let attempts = Arc::new(AtomicUsize::new(0));
    let done_notify = Arc::new(Notify::new());
    let conn_token = CancellationToken::new();

    let seen_c = Arc::clone(&seen_headers);
    let attempts_c = Arc::clone(&attempts);
    let notify_c = Arc::clone(&done_notify);
    let bcast_c = Arc::clone(&broadcasts);
    let conn_token_c = conn_token.clone();

    let streams = PeerBotSessionStreams::new(PeerBotSessionStreamsOptions {
        connection: Arc::new(move |_| Some(Arc::new(FakeBotSessionConn(conn_token_c.clone())))),
        unavailable_reason: None,
        request: Arc::new(move |_host_id, input, on_frame, _partition| {
            let seen = Arc::clone(&seen_c);
            let attempts = Arc::clone(&attempts_c);
            let notify = Arc::clone(&notify_c);
            Box::pin(async move {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                lock(&seen).push(input.last_event_id.clone());
                match n {
                    0 => {
                        if let Some(open) = &input.on_open {
                            open();
                        }
                        let frame = format!(
                            "id: ep1:4\nevent: snapshot\ndata: {}",
                            aiden_json::to_string(&json!({
                                "protocolVersion": 1,
                                "botId": "bot_1",
                                "epoch": "ep1",
                                "seq": 4,
                                "type": "snapshot",
                                "payload": {
                                    "session": {
                                        "botId": "bot_1",
                                        "epoch": "ep1",
                                        "seq": 4,
                                        "state": "idle",
                                        "interrupted": false,
                                        "entries": [],
                                        "hasOlder": false,
                                        "question": null,
                                        "approval": null
                                    }
                                }
                            }))
                        );
                        on_frame(frame);
                        Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
                    }
                    1 => {
                        notify.notify_one();
                        Err(PeerTransportError::new(
                            PeerTransportErrorCode::RequestFailed,
                            Some(503),
                            None,
                            None,
                            None,
                            None,
                        ))
                    }
                    _ => {
                        if let Some(sig) = input.signal {
                            sig.cancelled().await;
                        }
                        Ok(PeerRegistryResponse::StreamEnd(aiden_peer::PeerStreamEnd {
                            reason: PeerStreamEndReason::Eof,
                        }))
                    }
                }
            })
        }),
        broadcast: Arc::new(move |channel, payload| {
            assert_eq!(channel, PEER_BOT_SESSION_CHANNEL);
            lock(&bcast_c).push(payload);
        }),
        backoff: Arc::new(|attempt| if attempt <= 1 { 5 } else { 5_000 }),
        recycle_delay: Some(Arc::new(|| 5)),
        timers: Arc::new(TokioRunTimers::default()),
        liveness: None,
    });

    let sub1 = streams.subscribe("h1", "bot_1", "win_1").expect("sub1");
    assert_eq!(sub1.state, PeerBotSessionStreamState::Waiting);

    tokio::time::timeout(Duration::from_secs(2), done_notify.notified()).await.expect("second attempt should run");
    tokio::time::sleep(Duration::from_millis(25)).await;

    let hdrs = lock(&seen_headers).clone();
    assert_eq!(hdrs.first().cloned().flatten(), None);
    assert_eq!(hdrs.get(1).cloned().flatten().as_deref(), Some("ep1:4"), "reconnect replays Last-Event-ID");

    let has_failed = lock(&broadcasts).iter().any(|v| v.get("kind").and_then(Value::as_str) == Some("failed"));
    assert!(has_failed, "failed event should be broadcast on stream open failure");

    let sub2 = streams.subscribe("h1", "bot_1", "win_2").expect("sub2");
    assert!(sub2.failed.is_some(), "new subscriber should observe last failure");

    streams.wake_host("h1");
    tokio::time::sleep(Duration::from_millis(25)).await;
    let last_hdr = lock(&seen_headers).last().cloned().flatten();
    assert_eq!(last_hdr, None, "wake clears replay cursor");
    conn_token.cancel();
    streams.close();
}

#[test]
fn peer_stream_translator_consumes_constant_size_delta_settlement_done_event() {
    use aiden_peer::hosts::remote_stream_translator::{
        RemoteRunStatus, apply_remote_run_event, initial_remote_run_view,
    };
    use aiden_remote_host::streams::project::{
        RunContentProjection, RunProjectionContext, RunProjectionState, project_run_content_notification,
    };

    let chat = match json!({
        "id": "chat_delta",
        "title": "Delta",
        "workspaceId": "ws_1",
        "providerId": "openai",
        "model": "gpt-5",
        "summaryRevision": "rev_0000000000000000000000000000000000000000002",
        "createdAt": 1000.0,
        "updatedAt": 2000.0,
        "messages": [
            { "id": "u1", "role": "user", "content": "Hi", "createdAt": 1000.0 },
            { "id": "a_delta_42", "role": "assistant", "content": "Hello", "createdAt": 2000.0 }
        ]
    }) {
        Value::Object(o) => o,
        _ => unreachable!(),
    };
    let msg = chat.get("messages").and_then(Value::as_array).expect("messages")[1].as_object().expect("msg");
    let settlement = aiden_chats::chat_turn_settlement_for_renderer(
        &chat,
        Some(msg),
        Some("rev_0000000000000000000000000000000000000000001"),
    );
    let mut done_payload = aiden_json::Object::new();
    done_payload.insert("settlement", Value::Object(settlement.to_object()));

    let ctx = RunProjectionContext {
        chat_id: "chat_delta",
        turn_id: "turn_9",
        last_sequence: 1,
        cancel_requested: false,
        cancellation_source: "device",
    };
    let RunContentProjection::Event(projected) =
        project_run_content_notification(&mut RunProjectionState::default(), "chat:done", &done_payload, &ctx)
    else {
        panic!("expected projected done event");
    };
    assert_eq!(projected.event_type, "done");

    let view = initial_remote_run_view(Some("run_1".to_owned()), Some("chat_delta".to_owned()));
    let peer_event = aiden_peer::PeerRunEvent {
        protocol_version: 1,
        stream_id: "stream_1".to_owned(),
        sequence: 2,
        timestamp: "2026-12-23T00:00:00Z".to_owned(),
        event_type: projected.event_type.to_owned(),
        terminal: true,
        payload: projected.payload,
    };
    let step = apply_remote_run_event(&view, &peer_event);
    assert_eq!(step.view.status, RemoteRunStatus::Done);
    assert_eq!(step.view.done_message_id.as_deref(), Some("a_delta_42"));
    assert!(step.refetch);
}
