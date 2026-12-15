//! port-of: main/services/devices/device-hub-proxy.test.ts

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use aiden_devices::device_hub_proxy::{
    DeviceHubProxyCore, DeviceHubProxyServer, DeviceHubRoute, DeviceHubScope, ProxyHubTarget,
    check_proxy_origin_and_host, decide_device_hub_route, filter_hub_response_headers, hub_request_headers,
    is_proxy_loopback_port, renderer_proxy_origins,
};
use aiden_devices::mjpeg_still_frame::{MjpegStillFrameRepeater, StillFrameOptions};
use aiden_devices::shared::parse_device_stream_grant;

const UDID: &str = "5C1E4B7A-0000-4000-8000-000000000001";

#[derive(Debug, Clone)]
struct HubRecord {
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
    body: String,
    upgrade: bool,
}

struct FakeHub {
    origin: String,
    port: u16,
    records: Arc<Mutex<Vec<HubRecord>>>,
    received: Arc<Mutex<Vec<Vec<u8>>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeHub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake hub");
        let port = listener.local_addr().expect("hub addr").port();
        let origin = format!("http://127.0.0.1:{port}");
        let records = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let records_bg = Arc::clone(&records);
        let received_bg = Arc::clone(&received);
        let shutdown_bg = Arc::clone(&shutdown);
        let handle = thread::spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_bg.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = incoming else { continue };
                let rec = Arc::clone(&records_bg);
                let recv = Arc::clone(&received_bg);
                let _ignored = thread::spawn(move || {
                    let _ignored = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    let split = loop {
                        match stream.read(&mut tmp) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    break pos;
                                }
                            }
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..split]).to_string();
                    let mut body_bytes = buf[split + 4..].to_vec();
                    let mut lines = head.split("\r\n");
                    let req_line = lines.next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let url = parts.next().unwrap_or("").to_string();
                    let mut headers = BTreeMap::new();
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                        }
                    }
                    let upgrade = headers.get("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
                    let content_len = headers.get("content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                    while body_bytes.len() < content_len {
                        let Ok(n) = stream.read(&mut tmp) else { break };
                        if n == 0 {
                            break;
                        }
                        body_bytes.extend_from_slice(&tmp[..n]);
                    }
                    body_bytes.truncate(content_len);
                    let body = String::from_utf8_lossy(&body_bytes).to_string();
                    rec.lock().unwrap().push(HubRecord { method, url: url.clone(), headers, body, upgrade });
                    if upgrade {
                        let resp = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
                        let _ignored = stream.write_all(resp.as_bytes());
                        let msg = format!("hub:{url}");
                        let mut frame = vec![0x81u8, msg.len() as u8];
                        frame.extend_from_slice(msg.as_bytes());
                        let _ignored = stream.write_all(&frame);
                        let _ignored = stream.flush();
                        let _ignored = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        while let Ok(n) = stream.read(&mut tmp) {
                            if n == 0 {
                                break;
                            }
                            recv.lock().unwrap().push(tmp[..n].to_vec());
                        }
                        return;
                    }
                    if url.contains("reset=1") {
                        let _ignored = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 1000\r\n\r\npartial",
                        );
                        let _ignored = stream.flush();
                        let _ignored = stream.shutdown(Shutdown::Both);
                        return;
                    }
                    let json = format!(r#"{{"ok":true,"url":"{url}"}}"#);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: hub=1\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: max-age=600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                        json.len()
                    );
                    let _ignored = stream.write_all(resp.as_bytes());
                    let _ignored = stream.flush();
                });
            }
        });
        Self { origin, port, records, received, shutdown, handle: Some(handle) }
    }

    fn records(&self) -> Vec<HubRecord> {
        self.records.lock().unwrap().clone()
    }
}

impl Drop for FakeHub {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ignored = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.handle.take() {
            let _ignored = h.join();
        }
    }
}

struct HttpReply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

fn send_http(
    proxy: &DeviceHubProxyServer,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpReply {
    let mut stream = TcpStream::connect(("127.0.0.1", proxy.port())).expect("connect proxy");
    let _ignored = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let has_host = extra_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    if !has_host {
        req.push_str(&format!("Host: 127.0.0.1:{}\r\n", proxy.port()));
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream.write_all(req.as_bytes()).expect("write req");
    let mut raw = Vec::new();
    let _ignored = stream.read_to_end(&mut raw);
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status =
        lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let body_text =
        if split + 4 <= raw.len() { String::from_utf8_lossy(&raw[split + 4..]).to_string() } else { String::new() };
    HttpReply { status, headers, body: body_text }
}

fn send_ws_upgrade(
    proxy: &DeviceHubProxyServer,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> (u16, Option<TcpStream>, Option<String>) {
    let mut stream = TcpStream::connect(("127.0.0.1", proxy.port())).expect("connect proxy ws");
    let _ignored = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n",
        proxy.port()
    );
    let mut has_origin = false;
    for (k, v) in extra_headers {
        if k.eq_ignore_ascii_case("origin") {
            has_origin = true;
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_origin {
        req.push_str("Origin: file://\r\n");
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).expect("write ws req");
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    let split = loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return (0, None, None),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
            }
        }
    };
    let head = String::from_utf8_lossy(&buf[..split]);
    let status =
        head.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    if status != 101 {
        return (status, None, None);
    }
    let mut rest = buf[split + 4..].to_vec();
    if rest.len() < 2
        && let Ok(n) = stream.read(&mut tmp)
    {
        rest.extend_from_slice(&tmp[..n]);
    }
    let frame = if rest.len() >= 2 {
        let len = rest[1] as usize;
        if rest.len() >= 2 + len { Some(String::from_utf8_lossy(&rest[2..2 + len]).to_string()) } else { None }
    } else {
        None
    };
    (status, Some(stream), frame)
}

fn start_harness(
    hub_headers: BTreeMap<String, String>,
) -> (FakeHub, DeviceHubProxyServer, Arc<AtomicI64>, Arc<AtomicBool>) {
    let hub = FakeHub::start();
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let running = Arc::new(AtomicBool::new(true));
    let origin = hub.origin.clone();
    let running_c = Arc::clone(&running);
    let clock_c = Arc::clone(&clock);
    let proxy = DeviceHubProxyServer::start(
        Arc::new(move |host_id| {
            if host_id == "local" && running_c.load(Ordering::SeqCst) {
                Some(ProxyHubTarget::from_origin(origin.clone()))
            } else {
                None
            }
        }),
        vec!["file://".to_string(), "http://localhost:5173".to_string()],
        hub_headers,
        Arc::new(move || clock_c.load(Ordering::SeqCst)),
    )
    .expect("start proxy");
    (hub, proxy, clock, running)
}

/// ts: grants are 256-bit loopback tokens that rotate per mint
#[test]
fn grants_are_256_bit_and_rotate() {
    let (_hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let now = clock.load(Ordering::SeqCst);
    assert!(proxy.origin().starts_with("http://127.0.0.1:"));
    let g1 = proxy.mint_grant(now);
    let g2 = proxy.mint_grant(now);
    assert_eq!(g1.origin, proxy.origin());
    assert_eq!(g1.token.len(), 43);
    assert!(g1.token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    assert_ne!(g1.token, g2.token);
    assert_eq!(g1.expires_at, now + 60_000);
    assert_eq!(g2.expires_at, now + 60_000);
    assert!(parse_device_stream_grant(&serde_json::to_value(&g1).unwrap(), now).is_some());
    assert!(parse_device_stream_grant(&serde_json::to_value(&g1).unwrap(), g1.expires_at).is_none());
    proxy.close();
}

/// ts: the proxy's port is Aiden's own while it listens
#[test]
fn proxy_port_is_aidens_own() {
    let mut proxy = DeviceHubProxyServer::start(
        Arc::new(|_| None),
        vec!["file://".to_string()],
        BTreeMap::new(),
        Arc::new(|| 1_000),
    )
    .expect("start proxy");
    let port = proxy.port();
    assert!(is_proxy_loopback_port(port));
    proxy.close();
    assert!(!is_proxy_loopback_port(port));
}

/// ts: missing, wrong, and expired tokens are refused before reaching the hub
#[test]
fn missing_wrong_and_expired_tokens_refused() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    assert_eq!(send_http(&proxy, "GET", "/api/devices", &[], None).status, 401);
    let wrong = "x".repeat(43);
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={wrong}"), &[], None).status, 401);
    let grant = proxy.mint_grant(clock.load(Ordering::SeqCst));
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={}", grant.token), &[], None).status, 200);
    clock.store(grant.expires_at, Ordering::SeqCst);
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={}", grant.token), &[], None).status, 401);
    assert_eq!(send_ws_upgrade(&proxy, &format!("/api/devices/ws?t={}", grant.token), &[]).0, 401);
    assert_eq!(hub.records().len(), 1);
    proxy.close();
}

/// ts: only allowlisted routes reach the hub, and never exec, tools, or traversal
#[test]
fn only_allowlisted_routes_reach_hub() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    for bad in [
        "/vendor/serve-sim/api/exec",
        "/vendor/serve-sim/api/tools",
        "/vendor/serve-sim/api/tools/run",
        "/vendor/serve-sim/grid/api/start",
        "/vendor/serve-sim/helper/..%2f..%2fapi%2fexec/config",
        "/vendor/serve-sim/helper/%252e%252e/config",
        &format!("/vendor/serve-sim/helper/{UDID}/../../api/exec"),
        "/vendor/serve-sim/helper/./config",
        "/vendor/serve-sim/helper/a\\b/config",
        "/vendor/serve-sim/helper/a.b/config",
        "/api/devices/",
        "/api/devices/boot",
        "/",
        "/vendor/serve-emu/api/tap?device=emulator-5554",
        "/vendor/serve-emu/api/key?device=emulator-5554",
        "/vendor/serve-emu/api/apps/install?device=emulator-5554",
        "/vendor/serve-emu/webrtc/offer?device=emulator-5554",
        "/vendor/serve-emu/",
        "/vendor/serve-emu/api/fold",
        "/vendor/serve-emu/api/screenshot?device=-s",
        "/vendor/serve-emu/api/logcat",
        "/vendor/serve-emu/api/accessibility?device=emulator-5554&device=emulator-5556",
    ] {
        let sep = if bad.contains('?') { '&' } else { '?' };
        let resp = send_http(&proxy, "GET", &format!("{bad}{sep}t={token}"), &[], None);
        assert_eq!(resp.status, 404, "{bad}");
    }
    assert_eq!(hub.records().len(), 0);

    for path in [
        "/api/devices",
        "/vendor/serve-sim/api",
        "/vendor/serve-sim/api/event-log",
        "/vendor/serve-sim/api/event-log/events",
        &format!("/vendor/serve-sim/helper/{UDID}/stream.mjpeg"),
        &format!("/vendor/serve-sim/helper/{UDID}/stream.avcc"),
        &format!("/vendor/serve-sim/helper/{UDID}/config"),
        &format!("/vendor/serve-sim/helper/{UDID}/panel/3/stream.avcc"),
        &format!("/vendor/serve-sim/helper/{UDID}/ax"),
        "/vendor/serve-sim/appstate",
        "/vendor/serve-emu/api/devices",
        "/vendor/serve-emu/health",
    ] {
        assert_eq!(send_http(&proxy, "GET", &format!("{path}?t={token}"), &[], None).status, 200, "{path}");
    }
    for path in [&format!("/vendor/serve-sim/helper/{UDID}/ax"), "/vendor/serve-sim/api/event-log/events"] {
        assert_eq!(send_http(&proxy, "POST", &format!("{path}?t={token}"), &[], None).status, 405, "{path}");
    }
    assert_eq!(
        send_http(&proxy, "POST", &format!("/vendor/serve-emu/api/logcat?device=emulator-5554&t={token}"), &[], None)
            .status,
        405
    );
    for route in ["screenshot", "stream-mode", "stream-settings", "accessibility", "fold", "logcat"] {
        let path = format!("/vendor/serve-emu/api/{route}?device=emulator-5554&t={token}");
        assert_eq!(send_http(&proxy, "GET", &path, &[], None).status, 200, "{path}");
    }
    proxy.close();
}

/// ts: only screenshot capture accepts POST, and read routes answer 405
#[test]
fn only_screenshot_accepts_post_and_reads_answer_405() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    assert_eq!(send_http(&proxy, "POST", &format!("/api/devices?t={token}"), &[], None).status, 405);
    assert_eq!(send_http(&proxy, "DELETE", &format!("/api/devices?t={token}"), &[], None).status, 405);
    assert_eq!(hub.records().len(), 0);
    let body = format!(r#"{{"udid":"{UDID}"}}"#);
    let resp = send_http(
        &proxy,
        "POST",
        &format!("/vendor/serve-sim/api/screenshot?t={token}"),
        &[("content-type", "application/json"), ("origin", "file://")],
        Some(&body),
    );
    assert_eq!(resp.status, 200);
    let records = hub.records();
    assert_eq!(records[0].method, "POST");
    assert_eq!(records[0].body, body);
    proxy.close();
}

/// ts: the grant and host selector are stripped and credentials never cross
#[test]
fn grant_and_host_stripped_and_credentials_dropped() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    let resp = send_http(
        &proxy,
        "GET",
        &format!("/vendor/serve-sim/api/event-log?since=4&t={token}&host=local"),
        &[
            ("origin", "file://"),
            ("cookie", "session=secret"),
            ("authorization", "Bearer secret"),
            ("accept-encoding", "gzip"),
        ],
        None,
    );
    assert_eq!(resp.status, 200);
    let records = hub.records();
    let record = &records[0];
    assert_eq!(record.url, "/vendor/serve-sim/api/event-log?since=4");
    assert!(!record.headers.contains_key("cookie"));
    assert!(!record.headers.contains_key("authorization"));
    assert!(!record.headers.contains_key("accept-encoding"));
    assert_eq!(record.headers.get("origin").map(String::as_str), Some(hub.origin.as_str()));
    assert_eq!(record.headers.get("host").map(String::as_str), Some(format!("127.0.0.1:{}", hub.port).as_str()));
    assert_eq!(resp.headers.get("cache-control").map(String::as_str), Some("no-store, no-transform"));
    assert!(!resp.headers.contains_key("set-cookie"));
    assert_eq!(resp.headers.get("access-control-allow-origin").map(String::as_str), Some("file://"));
    assert!(!resp.body.contains(&token));
    proxy.close();
}

/// ts: foreign origins and rebinding hosts are refused, and preflight is scoped
#[test]
fn foreign_origins_and_rebinding_hosts_refused() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    assert_eq!(
        send_http(&proxy, "GET", &format!("/api/devices?t={token}"), &[("origin", "https://evil.example")], None)
            .status,
        403
    );
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={token}"), &[("origin", "null")], None).status, 403);
    assert_eq!(
        send_http(&proxy, "GET", &format!("/api/devices?t={token}"), &[("host", "evil.example")], None).status,
        403
    );
    assert_eq!(
        send_ws_upgrade(&proxy, &format!("/api/devices/ws?t={token}"), &[("origin", "https://evil.example")]).0,
        403
    );
    assert_eq!(hub.records().len(), 0);

    let dev =
        send_http(&proxy, "GET", &format!("/api/devices?t={token}"), &[("origin", "http://localhost:5173")], None);
    assert_eq!(dev.status, 200);
    let preflight = send_http(
        &proxy,
        "OPTIONS",
        &format!("/vendor/serve-sim/api/screenshot?t={token}"),
        &[("origin", "file://"), ("access-control-request-method", "POST")],
        None,
    );
    assert_eq!(preflight.status, 204);
    assert_eq!(preflight.headers.get("access-control-allow-origin").map(String::as_str), Some("file://"));
    assert_eq!(preflight.headers.get("access-control-allow-methods").map(String::as_str), Some("GET, HEAD, POST"));
    let read_preflight =
        send_http(&proxy, "OPTIONS", &format!("/api/devices?t={token}"), &[("origin", "file://")], None);
    assert_eq!(read_preflight.status, 204);
    assert_eq!(read_preflight.headers.get("access-control-allow-methods").map(String::as_str), Some("GET, HEAD"));
    assert_eq!(hub.records().len(), 1);
    assert!(check_proxy_origin_and_host(Some("127.0.0.1:52011"), 52011, Some("file://"), &["file://".to_string()]));
    proxy.close();
}

/// ts: redirects and hop-by-hop headers never reach the renderer
#[test]
fn redirects_and_hop_by_hop_headers_dropped() {
    let mut headers = BTreeMap::new();
    headers.insert("location".to_string(), "http://127.0.0.1:52000/elsewhere".to_string());
    headers.insert("content-type".to_string(), "image/png".to_string());
    headers.insert("connection".to_string(), "keep-alive".to_string());
    headers.insert("keep-alive".to_string(), "timeout=5".to_string());
    headers.insert("content-encoding".to_string(), "gzip".to_string());
    headers.insert("transfer-encoding".to_string(), "chunked".to_string());
    let filtered = filter_hub_response_headers(&headers);
    assert!(!filtered.contains_key("location"));
    assert!(!filtered.contains_key("connection"));
    assert!(!filtered.contains_key("keep-alive"));
    assert!(!filtered.contains_key("content-encoding"));
    assert!(!filtered.contains_key("transfer-encoding"));
    assert_eq!(filtered.get("content-type").map(String::as_str), Some("image/png"));
}

/// ts: closing a host ends its open sockets and leaves other hosts alone
#[test]
fn closing_host_ends_only_its_sockets() {
    let (_hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    let (status, stream, frame) =
        send_ws_upgrade(&proxy, &format!("/vendor/serve-sim/helper/ws?device={UDID}&t={token}"), &[]);
    assert_eq!(status, 101);
    assert_eq!(frame.as_deref(), Some(format!("hub:/vendor/serve-sim/helper/ws?device={UDID}").as_str()));
    let mut stream = stream.expect("ws stream");
    proxy.close_host("studio");
    // Unrelated host close leaves our local socket open.
    assert!(stream.write_all(&[0x89, 0x00]).is_ok());
    proxy.close_host("local");
    let _ignored = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = [0u8; 16];
    let closed = matches!(stream.read(&mut buf), Ok(0) | Err(_));
    assert!(closed);
    proxy.close();
}

/// ts: a hub that resets mid-response ends that response without crashing the proxy
#[test]
fn hub_reset_mid_response_handled_cleanly() {
    let (_hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    let resp = send_http(&proxy, "GET", &format!("/api/devices?reset=1&t={token}"), &[("origin", "file://")], None);
    assert_eq!(resp.status, 200);
    // Proxy keeps serving after the reset.
    let token2 = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={token2}"), &[], None).status, 200);
    proxy.close();
}

/// ts: a still MJPEG frame reaches the client twice, so a browser paints it
#[test]
fn still_mjpeg_frame_reaches_client_twice() {
    let mut rep = MjpegStillFrameRepeater::new("frame", StillFrameOptions::default());
    let mut out = Vec::new();
    let frame = b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 4\r\n\r\nJPEG\r\n";
    out.extend_from_slice(rep.push_chunk(frame, 0));
    rep.advance_to(100, |_, c| out.extend_from_slice(c));
    let s = String::from_utf8_lossy(&out);
    assert_eq!(s.matches("JPEG").count(), 2);
}

/// ts: a stopped hub answers 503
#[test]
fn stopped_hub_answers_503() {
    let (_hub, mut proxy, clock, running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    running.store(false, Ordering::SeqCst);
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={token}"), &[], None).status, 503);
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={token}&host=remote"), &[], None).status, 503);
    proxy.close();
}

/// ts: allowlisted WebSocket upgrades are piped end to end
#[test]
fn allowlisted_ws_upgrades_permitted() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    let (status, stream, frame) =
        send_ws_upgrade(&proxy, &format!("/vendor/serve-sim/helper/ws?device={UDID}&t={token}&host=local"), &[]);
    assert_eq!(status, 101);
    assert_eq!(frame.as_deref(), Some(format!("hub:/vendor/serve-sim/helper/ws?device={UDID}").as_str()));
    let records = hub.records();
    assert!(records[0].upgrade);
    assert_eq!(records[0].headers.get("sec-websocket-key").map(String::as_str), Some("dGhlIHNhbXBsZSBub25jZQ=="));
    assert_eq!(records[0].headers.get("origin").map(String::as_str), Some(hub.origin.as_str()));
    let mut stream = stream.expect("ws stream");
    let payload = [0x82u8, 0x80, 1, 2, 3, 4];
    stream.write_all(&payload).expect("write ws payload");
    let _ignored = stream.flush();
    for _ in 0..5000 {
        if !hub.received.lock().unwrap().is_empty() {
            break;
        }
        thread::yield_now();
    }
    let flat: Vec<u8> = hub.received.lock().unwrap().iter().flatten().copied().collect();
    assert_eq!(flat, payload);
    drop(stream);

    let (list_status, list_stream, _) = send_ws_upgrade(&proxy, &format!("/api/devices/ws?t={token}"), &[]);
    assert_eq!(list_status, 101);
    drop(list_stream);
    proxy.close();
}

/// ts: main's hub headers reach a loopback hub on requests and upgrades, and the caller cannot supply or override them
#[test]
fn main_hub_headers_cannot_be_overridden() {
    let hub_headers = BTreeMap::from([("x-hub-key".to_string(), "main-only".to_string())]);
    let (hub, mut proxy, clock, _running) = start_harness(hub_headers);
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    let resp = send_http(
        &proxy,
        "GET",
        &format!("/api/devices?t={token}"),
        &[("origin", "file://"), ("x-hub-key", "guessed")],
        None,
    );
    assert_eq!(resp.status, 200);
    let (status, stream, _frame) = send_ws_upgrade(
        &proxy,
        &format!("/vendor/serve-sim/helper/ws?device={UDID}&t={token}&host=local"),
        &[("origin", "file://"), ("x-hub-key", "guessed")],
    );
    assert_eq!(status, 101);
    drop(stream);
    let records = hub.records();
    let summary: Vec<(bool, Option<String>)> =
        records.iter().map(|r| (r.upgrade, r.headers.get("x-hub-key").cloned())).collect();
    assert_eq!(summary, vec![(false, Some("main-only".to_string())), (true, Some("main-only".to_string()))]);
    proxy.close();
}

/// ts: the renderer origins are the packaged file:// renderer plus a well-formed dev server
#[test]
fn renderer_origins_include_file_and_valid_dev_server() {
    let valid = HashMap::from([("AIDEN_RENDERER_URL".to_string(), "http://127.0.0.1:5173/index.html".to_string())]);
    assert_eq!(renderer_proxy_origins(&valid), vec!["file://", "http://127.0.0.1:5173"]);
    let invalid = HashMap::from([("AIDEN_RENDERER_URL".to_string(), "not a url".to_string())]);
    assert_eq!(renderer_proxy_origins(&invalid), vec!["file://"]);
    let empty = HashMap::new();
    assert_eq!(renderer_proxy_origins(&empty), vec!["file://"]);
}

/// ts: a client that resets while its host resolves never crashes the proxy
#[test]
fn client_reset_during_host_resolution_is_safe() {
    let (_hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    {
        let mut stream = TcpStream::connect(("127.0.0.1", proxy.port())).expect("connect");
        let _ignored = stream.write_all(format!("GET /api/devices?t={token} HTTP/1.1\r\n").as_bytes());
        // Drop without completing headers.
    }
    thread::yield_now();
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={token}"), &[], None).status, 200);
    proxy.close();
}

/// ts: WebSocket upgrades on other paths are refused without reaching the hub
#[test]
fn ws_upgrades_on_other_paths_refused() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    assert_eq!(send_ws_upgrade(&proxy, &format!("/vendor/serve-sim/api/exec?t={token}"), &[]).0, 404);
    assert_eq!(send_ws_upgrade(&proxy, &format!("/vendor/serve-sim/helper/ws?t={token}"), &[]).0, 404);
    assert_eq!(send_ws_upgrade(&proxy, &format!("/vendor/serve-emu/api/exec?t={token}"), &[]).0, 404);
    assert_eq!(hub.records().len(), 0);
    assert!(matches!(
        decide_device_hub_route("POST", "/api/devices/ws", &[], true),
        DeviceHubRoute::Denied { status: 405, .. }
    ));
    proxy.close();
}

/// ts: a paired Mac's hub is reached over pinned TLS with main's credential, never the renderer's parameters
#[test]
fn paired_mac_hub_uses_main_credential_not_renderer_params() {
    let hub = FakeHub::start();
    let origin = hub.origin.clone();
    let mut proxy = DeviceHubProxyServer::start(
        Arc::new(move |host_id| {
            if host_id == "peer-mac" {
                Some(ProxyHubTarget {
                    origin: origin.clone(),
                    base_path: "/api/aiden/v1/simulators/hub".to_string(),
                    headers: BTreeMap::from([
                        ("authorization".to_string(), "Bearer main-peer-cred".to_string()),
                        ("aiden-protocol-version".to_string(), "1".to_string()),
                    ]),
                })
            } else {
                None
            }
        }),
        vec!["file://".to_string()],
        BTreeMap::new(),
        Arc::new(|| 1_000),
    )
    .expect("start peer proxy");
    let token = proxy.mint_grant(1_000).token;
    let resp = send_http(
        &proxy,
        "GET",
        &format!("/api/devices?t={token}&host=peer-mac"),
        &[("origin", "file://"), ("authorization", "Bearer renderer-spoof")],
        None,
    );
    assert_eq!(resp.status, 200);
    let records = hub.records();
    assert_eq!(records[0].url, "/api/aiden/v1/simulators/hub/api/devices");
    assert_eq!(records[0].headers.get("authorization").map(String::as_str), Some("Bearer main-peer-cred"));
    assert_eq!(records[0].headers.get("aiden-protocol-version").map(String::as_str), Some("1"));
    assert!(!records[0].url.contains(&token));
    assert!(!records[0].url.contains("host="));
    proxy.close();
}

/// ts: each serve-emu route takes only its own mutating method, and fold writes need operate scope
#[test]
fn serve_emu_routes_enforce_method_and_operate_scope() {
    let dev = vec![("device".to_string(), "emulator-5554".to_string())];
    assert!(matches!(
        decide_device_hub_route("POST", "/vendor/serve-emu/api/fold", &dev, false),
        DeviceHubRoute::Allowed { scope: DeviceHubScope::Operate, mutable: true, .. }
    ));
    assert!(matches!(
        decide_device_hub_route("PUT", "/vendor/serve-emu/api/fold", &dev, false),
        DeviceHubRoute::Denied { status: 405, .. }
    ));
    assert!(matches!(
        decide_device_hub_route("PUT", "/vendor/serve-emu/api/stream-mode", &dev, false),
        DeviceHubRoute::Allowed { scope: DeviceHubScope::Operate, mutable: true, .. }
    ));
    assert!(matches!(
        decide_device_hub_route("PATCH", "/vendor/serve-emu/api/stream-settings", &dev, false),
        DeviceHubRoute::Allowed { scope: DeviceHubScope::Operate, mutable: true, .. }
    ));
    assert!(matches!(
        decide_device_hub_route("GET", "/vendor/serve-emu/api/fold", &[], false),
        DeviceHubRoute::Denied { status: 404, .. }
    ));
    let mut headers = BTreeMap::new();
    headers.insert("x-test".to_string(), "1".to_string());
    let fwd = hub_request_headers(&headers, "http://127.0.0.1:4100", true);
    assert_eq!(fwd.get("origin").map(String::as_str), Some("http://127.0.0.1:4100"));
    assert_eq!(fwd.get("x-test").map(String::as_str), Some("1"));
}

/// ts: serve-emu's video and gesture socket is proxied for a named emulator
#[test]
fn serve_emu_ws_proxied_for_named_emulator() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    let (status, stream, frame) =
        send_ws_upgrade(&proxy, &format!("/vendor/serve-emu/ws?device=emulator-5554&t={token}"), &[]);
    assert_eq!(status, 101);
    assert_eq!(frame.as_deref(), Some("hub:/vendor/serve-emu/ws?device=emulator-5554"));
    drop(stream);
    assert_eq!(send_ws_upgrade(&proxy, &format!("/vendor/serve-emu/ws?t={token}"), &[]).0, 404);
    assert_eq!(hub.records().len(), 1);
    proxy.close();
}

/// ts: fold posture POSTs and stream-mode PUTs reach the hub with their bodies
#[test]
fn fold_post_and_stream_mode_put_build_upstream_paths() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    let fold_body = r#"{"posture":"folded"}"#;
    let fold_resp = send_http(
        &proxy,
        "POST",
        &format!("/vendor/serve-emu/api/fold?device=emulator-5554&t={token}"),
        &[("content-type", "application/json"), ("origin", "file://")],
        Some(fold_body),
    );
    assert_eq!(fold_resp.status, 200);
    let mode_body = r#"{"mode":"avcc"}"#;
    let mode_resp = send_http(
        &proxy,
        "PUT",
        &format!("/vendor/serve-emu/api/stream-mode?device=emulator-5554&t={token}"),
        &[("content-type", "application/json"), ("origin", "file://")],
        Some(mode_body),
    );
    assert_eq!(mode_resp.status, 200);
    let records = hub.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].method, "POST");
    assert_eq!(records[0].url, "/vendor/serve-emu/api/fold?device=emulator-5554");
    assert_eq!(records[0].body, fold_body);
    assert_eq!(records[1].method, "PUT");
    assert_eq!(records[1].url, "/vendor/serve-emu/api/stream-mode?device=emulator-5554");
    assert_eq!(records[1].body, mode_body);
    let _ = DeviceHubProxyCore::new(1, vec![]);
    proxy.close();
}

/// Not in the TS suite: the Rust proxy speaks plain HTTP only, so it must refuse what needs pinned TLS.
#[test]
fn an_upstream_that_is_not_a_loopback_hub_is_never_dialled() {
    for origin in ["https://studio-mac.invalid:8443", "http://studio-mac.invalid", "https://127.0.0.1:1"] {
        let mut proxy = DeviceHubProxyServer::start(
            Arc::new(move |_| {
                Some(ProxyHubTarget {
                    origin: origin.to_string(),
                    base_path: String::new(),
                    headers: BTreeMap::from([("authorization".to_string(), "Bearer peer".to_string())]),
                })
            }),
            vec!["file://".to_string()],
            BTreeMap::new(),
            Arc::new(|| 1_000),
        )
        .expect("start proxy");
        let token = proxy.mint_grant(1_000).token;
        assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={token}"), &[], None).status, 502);
        proxy.close();
    }
}

/// `URLSearchParams.get` takes the first `t`, and an oversized body never reaches the hub.
#[test]
fn repeated_tokens_and_oversized_bodies_are_refused() {
    let (hub, mut proxy, clock, _running) = start_harness(BTreeMap::new());
    let token = proxy.mint_grant(clock.load(Ordering::SeqCst)).token;
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t=wrong&t={token}"), &[], None).status, 401);
    assert_eq!(send_http(&proxy, "GET", &format!("/api/devices?t={token}&host="), &[], None).status, 200);
    let shot = format!("/vendor/serve-sim/api/screenshot?t={token}");
    assert_eq!(send_http(&proxy, "POST", &shot, &[("content-length", "999999999")], None).status, 413);
    assert_eq!(hub.records().len(), 1);
    proxy.close();
}

/// A viewer that leaves an idle stream frees the hub connection, and closing reaches half-open clients.
#[test]
fn leaving_an_idle_stream_and_closing_the_proxy_end_every_connection() {
    let hub = TcpListener::bind("127.0.0.1:0").expect("bind hub");
    let origin = format!("http://127.0.0.1:{}", hub.local_addr().unwrap().port());
    let mut proxy = DeviceHubProxyServer::start(
        Arc::new(move |_| Some(ProxyHubTarget::from_origin(origin.clone()))),
        vec!["file://".to_string()],
        BTreeMap::new(),
        Arc::new(|| 1_000),
    )
    .expect("start proxy");
    let token = proxy.mint_grant(1_000).token;
    let connect = || {
        let stream = TcpStream::connect(("127.0.0.1", proxy.port())).expect("connect proxy");
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream
    };

    let mut viewer = connect();
    let request = format!("GET /vendor/serve-sim/helper/{UDID}/stream.mjpeg?t={token} HTTP/1.1\r\n");
    viewer.write_all(format!("{request}Host: 127.0.0.1:{}\r\n\r\n", proxy.port()).as_bytes()).unwrap();
    let (mut upstream, _) = hub.accept().unwrap();
    upstream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = [0u8; 4096];
    assert!(upstream.read(&mut buf).unwrap() > 0);
    upstream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/x\r\n\r\n").unwrap();
    assert!(viewer.read(&mut buf).unwrap() > 0);
    drop(viewer);
    assert_eq!(upstream.read(&mut buf).unwrap(), 0, "the hub's stream ends with its viewer");

    let mut half_open = connect();
    half_open.write_all(b"GET /api/devices HTTP/1.1\r\n").unwrap();
    // Nothing answers half a request: this only gives the proxy time to take the connection.
    half_open.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    assert!(half_open.read(&mut buf).is_err());
    half_open.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    proxy.close();
    let ended = half_open.read(&mut buf);
    assert!(
        !matches!(&ended, Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)),
        "still open: {ended:?}"
    );
}
