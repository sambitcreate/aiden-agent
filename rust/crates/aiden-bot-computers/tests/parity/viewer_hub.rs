//! port-of: main/services/bot-computers/viewer-hub.test.ts
//! Parity tests for the loopback viewer hub and proxy, against the real loopback HTTP/WS server.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::too_many_lines
)]

use aiden_bot_computers::control::{BotComputerControlRegistry, ControlRunError};
use aiden_bot_computers::device_hub_proxy::{DeviceHubProxyOptions, start_device_hub_proxy};
use aiden_bot_computers::rfb_screen::{BotComputerLiveScreen, LiveFrame, LiveScreenUpdate};
use aiden_bot_computers::shared::{BOT_COMPUTER_VIEWER_HOST_ID, BOT_COMPUTER_VIEWER_SCROLL_TAG, BotComputerController};
use aiden_bot_computers::types::BotComputerTakeOverSource;
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerError, BotComputerScreen, CaptureOptions, KeyEvent, PointerEvent,
};
use aiden_bot_computers::viewer_hub::{
    BOT_COMPUTER_VIEWER_KEY_HEADER, BotComputerViewerHub, BotComputerViewerHubOptions, ViewerScreenProvider,
    random_viewer_key, start_bot_computer_viewer_hub,
};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;

const VM: &str = "aiden-bot-0123456789abcdef";
const BOT: &str = "bot-ada";

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        if Instant::now() > deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/* ── fake live screen ── */

struct FakeLiveScreen {
    weak: Weak<FakeLiveScreen>,
    width: AtomicU16,
    height: AtomicU16,
    version: AtomicU64,
    watchers: Mutex<Vec<(u64, Arc<dyn Fn(LiveScreenUpdate) + Send + Sync>)>>,
    next_id: AtomicU64,
    pointers: Arc<Mutex<Vec<PointerEvent>>>,
    keys: Arc<Mutex<Vec<KeyEvent>>>,
    closed: AtomicBool,
}

impl FakeLiveScreen {
    fn new(width: u16, height: u16) -> Arc<Self> {
        Arc::new_cyclic(|weak| Self {
            weak: weak.clone(),
            width: AtomicU16::new(width),
            height: AtomicU16::new(height),
            version: AtomicU64::new(1),
            watchers: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            pointers: Arc::new(Mutex::new(Vec::new())),
            keys: Arc::new(Mutex::new(Vec::new())),
            closed: AtomicBool::new(false),
        })
    }

    fn notify(&self, resized: bool) {
        let version = self.version.fetch_add(1, Ordering::SeqCst) + 1;
        let width = self.width.load(Ordering::SeqCst);
        let height = self.height.load(Ordering::SeqCst);
        let list: Vec<Arc<dyn Fn(LiveScreenUpdate) + Send + Sync>> =
            self.watchers.lock().unwrap().iter().map(|(_, cb)| Arc::clone(cb)).collect();
        for cb in list {
            cb(LiveScreenUpdate { version, resized, width, height });
        }
    }

    fn paint(&self) {
        self.notify(false);
    }

    fn resize(&self, width: u16, height: u16) {
        self.width.store(width, Ordering::SeqCst);
        self.height.store(height, Ordering::SeqCst);
        self.notify(true);
    }
}

#[async_trait]
impl BotComputerScreen for FakeLiveScreen {
    async fn capture(&self, _options: CaptureOptions) -> Result<BotComputerCapture, String> {
        Ok(BotComputerCapture {
            image: format!("JPEG v{}", self.version.load(Ordering::SeqCst)).into_bytes(),
            mime_type: "image/jpeg".to_owned(),
            width: u32::from(self.width.load(Ordering::SeqCst)),
            height: u32::from(self.height.load(Ordering::SeqCst)),
            framebuffer_width: u32::from(self.width.load(Ordering::SeqCst)),
            framebuffer_height: u32::from(self.height.load(Ordering::SeqCst)),
        })
    }
    async fn pointer(&self, event: PointerEvent) -> Result<(), String> {
        self.pointers.lock().unwrap().push(event);
        Ok(())
    }
    async fn key(&self, event: KeyEvent) -> Result<(), String> {
        self.keys.lock().unwrap().push(event);
        Ok(())
    }
    async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn live_handle(&self) -> Option<Arc<dyn BotComputerLiveScreen>> {
        self.weak.upgrade().map(|strong| strong as Arc<dyn BotComputerLiveScreen>)
    }
}

#[async_trait]
impl BotComputerLiveScreen for FakeLiveScreen {
    fn size_opt(&self) -> Option<(u16, u16)> {
        Some((self.width.load(Ordering::SeqCst), self.height.load(Ordering::SeqCst)))
    }
    fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }
    fn watch_live(&self, listener: Arc<dyn Fn(LiveScreenUpdate) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.watchers.lock().unwrap().push((id, listener));
        let weak = self.weak.clone();
        Box::new(move || {
            if let Some(screen) = weak.upgrade() {
                screen.watchers.lock().unwrap().retain(|(wid, _)| *wid != id);
            }
        })
    }
    async fn jpeg(&self, _quality: u8, _max_width: u32) -> Result<LiveFrame, String> {
        let version = self.version.load(Ordering::SeqCst);
        Ok(LiveFrame {
            image: format!("JPEG v{version}").into_bytes(),
            width: u32::from(self.width.load(Ordering::SeqCst)),
            height: u32::from(self.height.load(Ordering::SeqCst)),
            version,
        })
    }
    fn on_disconnect_live(&self, _listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

/* ── HTTP / WebSocket client helpers ── */

fn parse_origin(origin: &str) -> String {
    origin.strip_prefix("http://").unwrap_or(origin).trim_end_matches('/').to_owned()
}

fn header_lines(headers: &[(&str, &str)]) -> String {
    headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect()
}

async fn open_stream(
    origin: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (u16, BTreeMap<String, String>, TcpStream, Vec<u8>) {
    let addr = parse_origin(origin);
    let mut stream = TcpStream::connect(&addr).await.unwrap();
    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let host_line = if has_host { String::new() } else { format!("Host: {addr}\r\n") };
    let request = format!("GET {path} HTTP/1.1\r\n{host_line}{}Connection: close\r\n\r\n", header_lines(headers));
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut chunk).await.unwrap();
        if n == 0 {
            panic!("connection closed before headers");
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let mut map = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            map.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let body = buf[end + 4..].to_vec();
    (status, map, stream, body)
}

#[derive(Debug, PartialEq, Eq)]
struct Part {
    headers: BTreeMap<String, String>,
    body: String,
}

fn parts(bytes: &[u8]) -> Vec<Part> {
    let mut found = Vec::new();
    let mut cursor = 0usize;
    let delimiter = b"--frame\r\n";
    loop {
        let Some(start) = bytes[cursor..].windows(delimiter.len()).position(|w| w == delimiter).map(|p| p + cursor)
        else {
            return found;
        };
        let Some(header_end) = bytes[start..].windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + start) else {
            return found;
        };
        let header_text = String::from_utf8_lossy(&bytes[start + delimiter.len()..header_end]).into_owned();
        let mut headers = BTreeMap::new();
        for line in header_text.split("\r\n") {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let body_start = header_end + 4;
        if bytes.len() < body_start + length + 2 {
            return found;
        }
        assert_eq!(&bytes[body_start + length..body_start + length + 2], b"\r\n");
        found.push(Part {
            headers,
            body: String::from_utf8_lossy(&bytes[body_start..body_start + length]).into_owned(),
        });
        cursor = body_start + length + 2;
    }
}

struct WsState {
    messages: Vec<(u8, Vec<u8>)>,
    closed: bool,
}

struct WsClient {
    write: OwnedWriteHalf,
    state: Arc<Mutex<WsState>>,
    status: u16,
    reader_task: tokio::task::JoinHandle<()>,
}

fn ws_frame_bytes(opcode: u8, payload: &[u8], masked: bool, fin: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.push((if fin { 0x80 } else { 0 }) | opcode);
    let mask_bit = if masked { 0x80 } else { 0 };
    if payload.len() < 126 {
        out.push(mask_bit | payload.len() as u8);
    } else {
        out.push(mask_bit | 126);
        out.push(((payload.len() >> 8) & 0xff) as u8);
        out.push((payload.len() & 0xff) as u8);
    }
    if masked {
        let mask = [0x11u8, 0x22, 0x33, 0x44];
        out.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            out.push(b ^ mask[i % 4]);
        }
    } else {
        out.extend_from_slice(payload);
    }
    out
}

async fn open_ws(origin: &str, path: &str, headers: &[(&str, &str)]) -> WsClient {
    let addr = parse_origin(origin);
    let mut stream = TcpStream::connect(&addr).await.unwrap();
    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let host_line = if has_host { String::new() } else { format!("Host: {addr}\r\n") };
    let request = format!(
        "GET {path} HTTP/1.1\r\n{host_line}Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{}\r\n",
        header_lines(headers)
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut chunk).await.unwrap();
        if n == 0 {
            break buf.len();
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end.min(buf.len())]).into_owned();
    let status: u16 =
        head.lines().next().and_then(|line| line.split(' ').nth(1)).and_then(|code| code.parse().ok()).unwrap_or(0);
    let (mut reader, write) = stream.into_split();
    let state = Arc::new(Mutex::new(WsState { messages: Vec::new(), closed: false }));
    let state_bg = Arc::clone(&state);
    let initial = buf[end.min(buf.len()) + if end < buf.len() { 4 } else { 0 }..].to_vec();
    let reader_task = tokio::spawn(async move {
        let mut pending = initial;
        let mut read_buf = [0u8; 4096];
        loop {
            loop {
                if pending.len() < 2 {
                    break;
                }
                let opcode = pending[0] & 0x0f;
                let mut length = (pending[1] & 0x7f) as usize;
                let mut offset = 2;
                if length == 126 {
                    if pending.len() < 4 {
                        break;
                    }
                    length = u16::from_be_bytes([pending[2], pending[3]]) as usize;
                    offset = 4;
                }
                if pending.len() < offset + length {
                    break;
                }
                let payload = pending[offset..offset + length].to_vec();
                pending.drain(..offset + length);
                state_bg.lock().unwrap().messages.push((opcode, payload));
            }
            match reader.read(&mut read_buf).await {
                Ok(0) | Err(_) => {
                    state_bg.lock().unwrap().closed = true;
                    break;
                }
                Ok(n) => pending.extend_from_slice(&read_buf[..n]),
            }
        }
    });
    WsClient { write, state, status, reader_task }
}

impl WsClient {
    fn status(&self) -> u16 {
        self.status
    }
    fn closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }
    fn messages(&self) -> Vec<(u8, Vec<u8>)> {
        self.state.lock().unwrap().messages.clone()
    }
    async fn send(&mut self, tag: u8, body: serde_json::Value) {
        let mut payload = vec![tag];
        payload.extend_from_slice(serde_json::to_string(&body).unwrap().as_bytes());
        self.send_raw(0x2, &payload, true, true).await;
    }
    async fn send_raw(&mut self, opcode: u8, payload: &[u8], masked: bool, fin: bool) {
        let frame = ws_frame_bytes(opcode, payload, masked, fin);
        let _ = self.write.write_all(&frame).await;
        let _ = self.write.flush().await;
    }
    async fn close(mut self) {
        let _ = self.write.shutdown().await;
        self.reader_task.abort();
    }
}

struct HubHarness {
    screen: Arc<FakeLiveScreen>,
    hub: Arc<BotComputerViewerHub>,
    proxy_origin: String,
    key: String,
    control: BotComputerControlRegistry,
    touches: Arc<Mutex<Vec<String>>>,
    proxy_token: String,
}

async fn with_hub(keep_alive_ms: u64, run: impl AsyncFnOnce(HubHarness)) {
    let screen = FakeLiveScreen::new(40, 30);
    let control = BotComputerControlRegistry::new();
    let touches = Arc::new(Mutex::new(Vec::new()));
    let key = random_viewer_key();
    let screen_for_options = Arc::clone(&screen);
    let screen_provider: ViewerScreenProvider = Arc::new(move |_bot, _cancel| {
        let screen = Arc::clone(&screen_for_options);
        Box::pin(async move { Ok(screen as Arc<dyn BotComputerLiveScreen>) })
    });
    let touches_for_hub = Arc::clone(&touches);
    let hub = start_bot_computer_viewer_hub(BotComputerViewerHubOptions {
        frame_interval_ms: 30,
        keep_alive_ms,
        input_touch_ms: 0,
        ..BotComputerViewerHubOptions::new(
            key.clone(),
            Arc::new(|vm: &str| if vm == VM { vec![BOT.to_owned()] } else { Vec::new() }),
            screen_provider,
            Arc::new(control.clone()),
            Arc::new(move |bot: &str| touches_for_hub.lock().unwrap().push(bot.to_owned())),
        )
    })
    .await
    .unwrap();
    let hub = Arc::new(hub);
    let hub_origin = hub.origin().to_owned();
    let mut headers = BTreeMap::new();
    headers.insert(BOT_COMPUTER_VIEWER_KEY_HEADER.to_owned(), key.clone());
    let proxy = start_device_hub_proxy(DeviceHubProxyOptions {
        resolve_hub: Arc::new(
            move |host_id: &str| {
                if host_id == BOT_COMPUTER_VIEWER_HOST_ID { Some(hub_origin.clone()) } else { None }
            },
        ),
        allowed_origins: vec!["file://".to_owned()],
        now_ms: None,
        grant_ttl_ms: 60_000,
        hub_headers: headers,
    })
    .await
    .unwrap();
    let proxy_origin = proxy.origin().to_owned();
    let proxy_token = proxy.mint_grant().token;
    let harness = HubHarness { screen, hub: Arc::clone(&hub), proxy_origin, key, control, touches, proxy_token };
    run(harness).await;
    proxy.close().await;
    hub.close().await;
}

fn proxied(_origin: &str, token: &str, path: &str) -> String {
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}t={token}&host={BOT_COMPUTER_VIEWER_HOST_ID}")
}

fn hub_headers(hub: &BotComputerViewerHub, key: &str) -> Vec<(String, String)> {
    let host = parse_origin(hub.origin());
    vec![("host".to_owned(), host), (BOT_COMPUTER_VIEWER_KEY_HEADER.to_owned(), key.to_owned())]
}

async fn status_of(origin: &str, path: &str, headers: &[(&str, &str)]) -> u16 {
    let (status, _, mut stream, _) = open_stream(origin, path, headers).await;
    let _ = stream.shutdown().await;
    status
}

async fn bot_action(control: &BotComputerControlRegistry) -> tokio::task::JoinHandle<Result<(), ControlRunError>> {
    let control = control.clone();
    tokio::spawn(async move {
        control
            .run(BOT, None, |cancel| async move {
                cancel.cancelled().await;
                Err::<(), String>("taken over".to_owned())
            })
            .await
    })
}

/* ── tests ── */

/// ts: the screen streams as multipart JPEG through the proxy, a part per change, and a late viewer gets the current picture at once
#[tokio::test]
async fn the_screen_streams_as_multipart_jpeg_through_the_proxy_a_part_per_change_and_a_late_viewer_gets_the_current_picture_at_once()
 {
    with_hub(60_000, async |h| {
        let path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/{VM}/stream.mjpeg"));
        let (status, headers, mut stream, mut body) =
            open_stream(&h.proxy_origin, &path, &[("origin", "file://")]).await;
        assert_eq!(status, 200);
        assert_eq!(headers.get("content-type").map(String::as_str), Some("multipart/x-mixed-replace; boundary=frame"));
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-store, no-transform"));
        let mut chunk = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(5);
        while parts(&body).is_empty() && Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_millis(200), stream.read(&mut chunk))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            body.extend_from_slice(&chunk[..n]);
        }
        let first = parts(&body);
        assert_eq!(
            first[0].headers,
            BTreeMap::from([
                ("content-length".to_owned(), "7".to_owned()),
                ("content-type".to_owned(), "image/jpeg".to_owned()),
            ])
        );
        assert_eq!(first[0].body, "JPEG v1");
        h.screen.paint();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !parts(&body).iter().any(|part| part.body == "JPEG v2") && Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_millis(200), stream.read(&mut chunk))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        assert!(parts(&body).iter().any(|part| part.body == "JPEG v2"));
        // Nothing changed: a second viewer is sent the picture already taken, without encoding another.
        let path2 = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/{VM}/stream.mjpeg"));
        let (status2, _, mut stream2, mut body2) = open_stream(&h.proxy_origin, &path2, &[("origin", "file://")]).await;
        assert_eq!(status2, 200);
        let deadline = Instant::now() + Duration::from_secs(5);
        while parts(&body2).is_empty() && Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_millis(200), stream2.read(&mut chunk))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            body2.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(parts(&body2)[0].body, "JPEG v2");
        let _ = stream.shutdown().await;
        let _ = stream2.shutdown().await;
    })
    .await;
}

/// ts: frames are no faster than the frame interval however often the screen changes
#[tokio::test]
async fn frames_are_no_faster_than_the_frame_interval_however_often_the_screen_changes() {
    with_hub(60_000, async |h| {
        let headers = hub_headers(&h.hub, &h.key);
        let headers_ref: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (status, _, mut stream, mut body) =
            open_stream(h.hub.origin(), &format!("/vendor/serve-sim/helper/{VM}/stream.mjpeg"), &headers_ref).await;
        assert_eq!(status, 200);
        let mut chunk = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(5);
        while parts(&body).is_empty() && Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_millis(200), stream.read(&mut chunk))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            body.extend_from_slice(&chunk[..n]);
        }
        let before = parts(&body).len();
        let started = Instant::now();
        for frame in 0..10u64 {
            h.screen.paint();
            tokio::time::sleep(Duration::from_millis(5)).await;
            let _ = frame;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let n = tokio::time::timeout(Duration::from_millis(50), stream.read(&mut chunk))
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or(0);
        body.extend_from_slice(&chunk[..n]);
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let frames = parts(&body).len() - before;
        assert!(frames <= (elapsed_ms / 30) as usize + 2, "{frames} frames in {elapsed_ms} ms");
        assert!(frames >= 1, "changes keep producing frames");
        let _ = stream.shutdown().await;
    })
    .await;
}

/// ts: only main's proxy reaches the hub: no key, another Host or Origin, other routes and other VMs are refused
#[tokio::test]
async fn only_mains_proxy_reaches_the_hub_no_key_another_host_or_origin_other_routes_and_other_vms_are_refused() {
    with_hub(60_000, async |h| {
        let path = format!("/vendor/serve-sim/helper/{VM}/stream.mjpeg");
        let host = parse_origin(h.hub.origin());
        let hub = h.hub.origin();
        assert_eq!(status_of(hub, &path, &[("host", &host)]).await, 403, "no key");
        let wrong_key = format!("{}x", h.key);
        assert_eq!(
            status_of(hub, &path, &[("host", &host), (BOT_COMPUTER_VIEWER_KEY_HEADER, &wrong_key)]).await,
            403,
            "wrong key"
        );
        assert_eq!(
            status_of(hub, &path, &[("host", "localhost"), (BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key)]).await,
            403,
            "rebound Host"
        );
        assert_eq!(
            status_of(
                hub,
                &path,
                &[("host", &host), (BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key), ("origin", "https://evil.example")]
            )
            .await,
            403,
            "foreign Origin"
        );
        assert_eq!(
            status_of(
                hub,
                &path,
                &[("host", &host), (BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key), ("origin", h.hub.origin())]
            )
            .await,
            200,
            "the hub's own Origin"
        );
        assert_eq!(
            status_of(
                hub,
                "/vendor/serve-sim/helper/aiden-bot-ffffffffffffffff/stream.mjpeg",
                &[("host", &host), (BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key)]
            )
            .await,
            404
        );
        assert_eq!(
            status_of(
                hub,
                &format!("/vendor/serve-sim/helper/{VM}/stream.avcc"),
                &[("host", &host), (BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key)]
            )
            .await,
            404
        );
        assert_eq!(
            status_of(hub, "/vendor/serve-sim/api", &[("host", &host), (BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key)]).await,
            404
        );
        // Through the proxy: a grant and the renderer's Origin are needed.
        let proxy = h.proxy_origin.clone();
        let proxy_path = format!("{path}?host={BOT_COMPUTER_VIEWER_HOST_ID}");
        assert_eq!(status_of(&proxy, &proxy_path, &[("origin", "file://")]).await, 401);
        let proxied_path = proxied(&proxy, &h.proxy_token, &path);
        assert_eq!(status_of(&proxy, &proxied_path, &[("origin", "https://evil.example")]).await, 403);
        let local_path = proxied(&proxy, &h.proxy_token, &path)
            .replace(&format!("host={BOT_COMPUTER_VIEWER_HOST_ID}"), "host=local");
        assert_eq!(status_of(&proxy, &local_path, &[("origin", "file://")]).await, 503);

        let no_key = open_ws(hub, &format!("/vendor/serve-sim/helper/ws?device={VM}"), &[]).await;
        assert_eq!(no_key.status(), 403);
        let other_vm = open_ws(
            hub,
            "/vendor/serve-sim/helper/ws?device=aiden-bot-ffffffffffffffff",
            &[(BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key)],
        )
        .await;
        assert_eq!(other_vm.status(), 404);
        let two = open_ws(
            hub,
            &format!("/vendor/serve-sim/helper/ws?device={VM}&device={VM}"),
            &[(BOT_COMPUTER_VIEWER_KEY_HEADER, &h.key)],
        )
        .await;
        assert_eq!(two.status(), 404);
    })
    .await;
}

/// ts: the input socket tells the viewer the screen size on open and again after a resize
#[tokio::test]
async fn the_input_socket_tells_the_viewer_the_screen_size_on_open_and_again_after_a_resize() {
    with_hub(60_000, async |h| {
        let path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/ws?device={VM}"));
        let socket = open_ws(&h.proxy_origin, &path, &[("origin", "file://")]).await;
        assert_eq!(socket.status(), 101);
        let configs = |socket: &WsClient| -> Vec<serde_json::Value> {
            socket
                .messages()
                .into_iter()
                .filter(|(opcode, payload)| *opcode == 0x2 && payload.first() == Some(&0x82))
                .map(|(_, payload)| serde_json::from_slice(&payload[1..]).unwrap())
                .collect()
        };
        wait_until("first screen config", || configs(&socket).len() == 1).await;
        assert_eq!(configs(&socket)[0], serde_json::json!({"width":40,"height":30,"orientation":"portrait"}));
        h.screen.resize(64, 48);
        wait_until("resized screen config", || configs(&socket).len() == 2).await;
        assert_eq!(configs(&socket)[1], serde_json::json!({"width":64,"height":48,"orientation":"portrait"}));
        socket.close().await;
    })
    .await;
}

/// ts: a touch while the Bot drives takes over, interrupting the Bot's action, and that whole touch is swallowed
#[tokio::test]
async fn a_touch_while_the_bot_drives_takes_over_interrupting_the_bots_action_and_that_whole_touch_is_swallowed() {
    with_hub(60_000, async |h| {
        let action = bot_action(&h.control).await;
        let path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/ws?device={VM}"));
        let mut socket = open_ws(&h.proxy_origin, &path, &[("origin", "file://")]).await;
        socket.send(0x03, serde_json::json!({"type":"begin","x":0.5,"y":0.5})).await;
        assert!(action.await.unwrap().is_err());
        wait_until("controller person", || h.control.controller(BOT) == BotComputerController::Person).await;
        assert_eq!(h.control.taken_over_by(BOT), Some(BotComputerTakeOverSource::Input));
        socket.send(0x03, serde_json::json!({"type":"move","x":0.6,"y":0.5})).await;
        socket.send(0x03, serde_json::json!({"type":"end","x":0.6,"y":0.5})).await;
        // The next touch is the person's own: it clicks at framebuffer pixels.
        socket.send(0x03, serde_json::json!({"type":"begin","x":0.25,"y":0.5})).await;
        socket.send(0x03, serde_json::json!({"type":"move","x":1,"y":1})).await;
        socket.send(0x03, serde_json::json!({"type":"end","x":1,"y":1})).await;
        wait_until("the person's click", || h.screen.pointers.lock().unwrap().len() == 3).await;
        let pointers = h.screen.pointers.lock().unwrap().clone();
        assert_eq!(
            pointers,
            vec![
                PointerEvent { x: 10, y: 15, buttons: 1 },
                PointerEvent { x: 39, y: 29, buttons: 1 },
                PointerEvent { x: 39, y: 29, buttons: 0 },
            ]
        );
        socket.close().await;
    })
    .await;
}

/// ts: a key that takes over is swallowed with its release; the person's later keys reach the computer as keysyms
#[tokio::test]
async fn a_key_that_takes_over_is_swallowed_with_its_release_the_persons_later_keys_reach_the_computer_as_keysyms() {
    with_hub(60_000, async |h| {
        let path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/ws?device={VM}"));
        let mut socket = open_ws(&h.proxy_origin, &path, &[("origin", "file://")]).await;
        socket.send(0x06, serde_json::json!({"type":"down","usage":0x04})).await;
        wait_until("controller person", || h.control.controller(BOT) == BotComputerController::Person).await;
        socket.send(0x06, serde_json::json!({"type":"up","usage":0x04})).await;
        socket.send(0x06, serde_json::json!({"type":"down","usage":0xe3})).await;
        socket.send(0x06, serde_json::json!({"type":"down","usage":0x05})).await;
        socket.send(0x06, serde_json::json!({"type":"up","usage":0x05})).await;
        socket.send(0x06, serde_json::json!({"type":"up","usage":0xe3})).await;
        // A release without a press, and a key a Mac has no use for, send nothing.
        socket.send(0x06, serde_json::json!({"type":"up","usage":0x06})).await;
        socket.send(0x06, serde_json::json!({"type":"down","usage":0x46})).await;
        wait_until("keys", || h.screen.keys.lock().unwrap().len() >= 4).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            *h.screen.keys.lock().unwrap(),
            vec![
                KeyEvent { keysym: 0xffeb, down: true },
                KeyEvent { keysym: 0x62, down: true },
                KeyEvent { keysym: 0x62, down: false },
                KeyEvent { keysym: 0xffeb, down: false },
            ]
        );
        socket.close().await;
    })
    .await;
}

/// ts: Give back lifts whatever the person still holds, and the rest of that gesture never reaches the Bot's computer
#[tokio::test]
async fn give_back_lifts_whatever_the_person_still_holds_and_the_rest_of_that_gesture_never_reaches_the_bots_computer()
{
    with_hub(60_000, async |h| {
        h.control.take_over(BOT, BotComputerTakeOverSource::Viewer);
        let path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/ws?device={VM}"));
        let mut socket = open_ws(&h.proxy_origin, &path, &[("origin", "file://")]).await;
        socket.send(0x03, serde_json::json!({"type":"begin","x":0.5,"y":0.5})).await;
        socket.send(0x06, serde_json::json!({"type":"down","usage":0xe1})).await;
        wait_until("held", || h.screen.pointers.lock().unwrap().len() == 1 && h.screen.keys.lock().unwrap().len() == 1)
            .await;
        h.control.give_back(BOT);
        wait_until("lifted", || {
            h.screen.pointers.lock().unwrap().len() == 2 && h.screen.keys.lock().unwrap().len() == 2
        })
        .await;
        assert_eq!(h.screen.pointers.lock().unwrap()[1], PointerEvent { x: 20, y: 15, buttons: 0 });
        assert_eq!(h.screen.keys.lock().unwrap()[1], KeyEvent { keysym: 0xffe1, down: false });
        socket.send(0x03, serde_json::json!({"type":"move","x":0.1,"y":0.1})).await;
        socket.send(0x03, serde_json::json!({"type":"end","x":0.1,"y":0.1})).await;
        socket.send(0x06, serde_json::json!({"type":"up","usage":0xe1})).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(h.screen.pointers.lock().unwrap().len(), 2);
        assert_eq!(h.screen.keys.lock().unwrap().len(), 2);
        assert_eq!(h.control.controller(BOT), BotComputerController::Bot, "a gesture's tail never takes over again");
        socket.close().await;
    })
    .await;
}

/// ts: closing the viewer while the person holds a key or button lifts it
#[tokio::test]
async fn closing_the_viewer_while_the_person_holds_a_key_or_button_lifts_it() {
    with_hub(60_000, async |h| {
        h.control.take_over(BOT, BotComputerTakeOverSource::Viewer);
        let path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/ws?device={VM}"));
        let mut socket = open_ws(&h.proxy_origin, &path, &[("origin", "file://")]).await;
        socket.send(0x03, serde_json::json!({"type":"begin","x":0,"y":0})).await;
        socket.send(0x06, serde_json::json!({"type":"down","usage":0xe0})).await;
        wait_until("held", || h.screen.pointers.lock().unwrap().len() == 1 && h.screen.keys.lock().unwrap().len() == 1)
            .await;
        socket.close().await;
        wait_until("lifted on close", || {
            h.screen.pointers.lock().unwrap().len() == 2 && h.screen.keys.lock().unwrap().len() == 2
        })
        .await;
        assert_eq!(h.screen.pointers.lock().unwrap()[1], PointerEvent { x: 0, y: 0, buttons: 0 });
        assert_eq!(h.screen.keys.lock().unwrap()[1], KeyEvent { keysym: 0xffe3, down: false });
    })
    .await;
}

/// ts: scrolling takes over like any input, then becomes wheel clicks at the point, a step per 40 pixels
#[tokio::test]
async fn scrolling_takes_over_like_any_input_then_becomes_wheel_clicks_at_the_point_a_step_per_40_pixels() {
    with_hub(60_000, async |h| {
        let path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/ws?device={VM}"));
        let mut socket = open_ws(&h.proxy_origin, &path, &[("origin", "file://")]).await;
        socket.send(BOT_COMPUTER_VIEWER_SCROLL_TAG, serde_json::json!({"x":0.5,"y":0.5,"dx":0,"dy":400})).await;
        wait_until("controller person", || h.control.controller(BOT) == BotComputerController::Person).await;
        socket.send(BOT_COMPUTER_VIEWER_SCROLL_TAG, serde_json::json!({"x":0.5,"y":0.5,"dx":0,"dy":80})).await;
        // Small trackpad deltas add up to one step.
        socket.send(BOT_COMPUTER_VIEWER_SCROLL_TAG, serde_json::json!({"x":0.5,"y":0.5,"dx":0,"dy":-25})).await;
        socket.send(BOT_COMPUTER_VIEWER_SCROLL_TAG, serde_json::json!({"x":0.5,"y":0.5,"dx":0,"dy":-25})).await;
        socket.send(BOT_COMPUTER_VIEWER_SCROLL_TAG, serde_json::json!({"x":0.5,"y":0.5,"dx":-40,"dy":0})).await;
        wait_until("wheel clicks", || h.screen.pointers.lock().unwrap().len() == 8).await;
        let buttons: Vec<u8> = h.screen.pointers.lock().unwrap().iter().map(|p| p.buttons).collect();
        assert_eq!(buttons, vec![16, 0, 16, 0, 8, 0, 32, 0]);
        assert!(h.screen.pointers.lock().unwrap().iter().all(|p| p.x == 20 && p.y == 15));
        // A flick is capped, so one packet can't flood the guest.
        socket.send(BOT_COMPUTER_VIEWER_SCROLL_TAG, serde_json::json!({"x":0.5,"y":0.5,"dx":0,"dy":100000})).await;
        wait_until("capped flick", || h.screen.pointers.lock().unwrap().len() == 28).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(h.screen.pointers.lock().unwrap().len(), 28);
        socket.close().await;
    })
    .await;
}

/// ts: malformed WebSocket frames close the socket without reaching the computer
#[tokio::test]
async fn malformed_websocket_frames_close_the_socket_without_reaching_the_computer() {
    with_hub(60_000, async |h| {
        h.control.take_over(BOT, BotComputerTakeOverSource::Viewer);
        let path = format!("/vendor/serve-sim/helper/ws?device={VM}");
        let hub = h.hub.origin();
        let headers = [(BOT_COMPUTER_VIEWER_KEY_HEADER, h.key.as_str())];
        let close_code = |socket: &WsClient| -> Option<u16> {
            socket
                .messages()
                .into_iter()
                .find(|(op, _)| *op == 0x8)
                .and_then(|(_, payload)| payload.get(..2).map(|b| u16::from_be_bytes([b[0], b[1]])))
        };
        let mut touch = vec![0x03];
        touch.extend_from_slice(
            serde_json::to_string(&serde_json::json!({"type":"begin","x":0.5,"y":0.5})).unwrap().as_bytes(),
        );
        let mut unmasked = open_ws(hub, &path, &headers).await;
        unmasked.send_raw(0x2, &touch, false, true).await;
        wait_until("unmasked closed", || unmasked.closed()).await;
        assert_eq!(close_code(&unmasked), Some(1002));
        let mut fragmented = open_ws(hub, &path, &headers).await;
        fragmented.send_raw(0x2, &touch, true, false).await;
        wait_until("fragmented closed", || fragmented.closed()).await;
        assert_eq!(close_code(&fragmented), Some(1003));
        let mut oversize = open_ws(hub, &path, &headers).await;
        let mut big = touch.clone();
        big.extend(std::iter::repeat_n(0x20u8, 5_000));
        oversize.send_raw(0x2, &big, true, true).await;
        wait_until("oversize closed", || oversize.closed()).await;
        assert_eq!(close_code(&oversize), Some(1009));
        // Pings are answered, and unknown packets are ignored rather than fatal.
        let mut healthy = open_ws(hub, &path, &headers).await;
        healthy.send_raw(0x9, b"hi", true, true).await;
        healthy.send(0x04, serde_json::json!({"button":"home"})).await;
        healthy.send(0x03, serde_json::json!({"type":"begin","x":"left","y":0})).await;
        wait_until("pong", || healthy.messages().iter().any(|(op, _)| *op == 0xa)).await;
        assert!(!healthy.closed());
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(h.screen.pointers.lock().unwrap().is_empty());
        healthy.close().await;
    })
    .await;
}

/// ts: an open viewer keeps the computer awake, and the last one closing restarts its idle timer
#[tokio::test]
async fn an_open_viewer_keeps_the_computer_awake_and_the_last_one_closing_restarts_its_idle_timer() {
    with_hub(20, async |h| {
        let headers = hub_headers(&h.hub, &h.key);
        let headers_ref: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (_, _, mut stream, _body) =
            open_stream(h.hub.origin(), &format!("/vendor/serve-sim/helper/{VM}/stream.mjpeg"), &headers_ref).await;
        let socket = open_ws(
            h.hub.origin(),
            &format!("/vendor/serve-sim/helper/ws?device={VM}"),
            &[("host", headers[0].1.as_str()), (BOT_COMPUTER_VIEWER_KEY_HEADER, h.key.as_str())],
        )
        .await;
        wait_until("two viewers", || h.hub.viewers(BOT) == 2).await;
        let opened = h.touches.lock().unwrap().len();
        wait_until("keep alive touches", || h.touches.lock().unwrap().len() >= opened + 2).await;
        let _ = stream.shutdown().await;
        socket.close().await;
        wait_until("no viewers", || h.hub.viewers(BOT) == 0).await;
        let closed_at = h.touches.lock().unwrap().len();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(h.touches.lock().unwrap().len() <= closed_at + 1, "no keep-alive once nobody watches");
        assert!(h.touches.lock().unwrap().iter().all(|bot| bot == BOT));
    })
    .await;
}

/// ts: input left over from a computer's last run never ends the viewers of its next run
#[tokio::test]
async fn input_left_over_from_a_computers_last_run_never_ends_the_viewers_of_its_next_run() {
    let screens = [FakeLiveScreen::new(40, 30), FakeLiveScreen::new(40, 30)];
    let current = Arc::new(Mutex::new(Arc::clone(&screens[0])));
    let control = BotComputerControlRegistry::new();
    control.take_over(BOT, BotComputerTakeOverSource::Viewer);
    let key = random_viewer_key();
    let current_for_screen = Arc::clone(&current);
    let screen_provider: ViewerScreenProvider = Arc::new(move |_bot, _cancel| {
        let screen = Arc::clone(&current_for_screen.lock().unwrap());
        Box::pin(async move { Ok(screen as Arc<dyn BotComputerLiveScreen>) })
    });
    let hub = start_bot_computer_viewer_hub(BotComputerViewerHubOptions::new(
        key.clone(),
        Arc::new(|vm: &str| if vm == VM { vec![BOT.to_owned()] } else { Vec::new() }),
        screen_provider,
        Arc::new(control.clone()),
        Arc::new(|_: &str| {}),
    ))
    .await
    .unwrap();
    let path = format!("/vendor/serve-sim/helper/ws?device={VM}");
    let headers = [(BOT_COMPUTER_VIEWER_KEY_HEADER, key.as_str())];
    let mut first = open_ws(hub.origin(), &path, &headers).await;
    first.send(0x06, serde_json::json!({"type":"down","usage":0x04})).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    first.send(0x06, serde_json::json!({"type":"down","usage":0x05})).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    screens[0].close().await.unwrap();
    hub.close_vm(VM);
    wait_until("first closed", || first.closed()).await;
    *current.lock().unwrap() = Arc::clone(&screens[1]);
    let mut next = open_ws(hub.origin(), &path, &headers).await;
    assert_eq!(next.status(), 101);
    wait_until("one viewer", || hub.viewers(BOT) == 1).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!next.closed(), "the next run's viewer stays connected");
    assert_eq!(hub.viewers(BOT), 1);
    next.send(0x06, serde_json::json!({"type":"down","usage":0x06})).await;
    wait_until("key reaches next run", || screens[1].keys.lock().unwrap().len() == 1).await;
    assert_eq!(
        *screens[1].keys.lock().unwrap(),
        vec![KeyEvent { keysym: 0x63, down: true }],
        "and only its own input reaches its computer"
    );
    next.close().await;
    hub.close().await;
}

/// ts: closing a VM ends its streams and sockets
#[tokio::test]
async fn closing_a_vm_ends_its_streams_and_sockets() {
    with_hub(60_000, async |h| {
        let headers = hub_headers(&h.hub, &h.key);
        let headers_ref: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (_, _, mut stream, _) =
            open_stream(h.hub.origin(), &format!("/vendor/serve-sim/helper/{VM}/stream.mjpeg"), &headers_ref).await;
        let socket = open_ws(
            h.hub.origin(),
            &format!("/vendor/serve-sim/helper/ws?device={VM}"),
            &[("host", headers[0].1.as_str()), (BOT_COMPUTER_VIEWER_KEY_HEADER, h.key.as_str())],
        )
        .await;
        wait_until("two viewers", || h.hub.viewers(BOT) == 2).await;
        let mut chunk = [0u8; 512];
        h.hub.close_vm(VM);
        wait_until("socket closed", || socket.closed()).await;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut stream_ended = false;
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(100), stream.read(&mut chunk)).await {
                Ok(Ok(0)) | Ok(Err(_)) => {
                    stream_ended = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(stream_ended, "stream ended");
        wait_until("no viewers", || h.hub.viewers(BOT) == 0).await;
    })
    .await;
}

/// ts: the Simulator's device stream client drives the Bot's computer through the proxy unchanged
#[tokio::test]
async fn the_simulators_device_stream_client_drives_the_bots_computer_through_the_proxy_unchanged() {
    with_hub(60_000, async |h| {
        // The stream the Computer tab's <img> loads through the proxy.
        let stream_path =
            proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/{VM}/stream.mjpeg"));
        let (status, headers, mut stream, mut body) =
            open_stream(&h.proxy_origin, &stream_path, &[("origin", "file://")]).await;
        assert_eq!(status, 200);
        assert!(
            headers.get("content-type").is_some_and(|ct| ct.starts_with("multipart/x-mixed-replace")),
            "content-type: {:?}",
            headers.get("content-type")
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut chunk = [0u8; 4096];
        while !String::from_utf8_lossy(&body).contains("--frame\r\nContent-Type: image/jpeg")
            && Instant::now() < deadline
        {
            match tokio::time::timeout(Duration::from_millis(100), stream.read(&mut chunk)).await {
                Ok(Ok(0)) | Ok(Err(_)) => break,
                Ok(Ok(n)) => body.extend_from_slice(&chunk[..n]),
                _ => {}
            }
        }
        assert!(
            String::from_utf8_lossy(&body).contains("--frame\r\nContent-Type: image/jpeg"),
            "the URL the client hands the <img> serves the screen"
        );
        let _ = stream.shutdown().await;

        // The input socket the Simulator's device stream client opens through the proxy.
        let ws_path = proxied(&h.proxy_origin, &h.proxy_token, &format!("/vendor/serve-sim/helper/ws?device={VM}"));
        let mut socket = open_ws(&h.proxy_origin, &ws_path, &[("origin", "file://")]).await;
        assert_eq!(socket.status(), 101);
        let configs = |socket: &WsClient| -> Vec<serde_json::Value> {
            socket
                .messages()
                .into_iter()
                .filter(|(opcode, payload)| *opcode == 0x2 && payload.first() == Some(&0x82))
                .map(|(_, payload)| serde_json::from_slice(&payload[1..]).unwrap())
                .collect()
        };
        wait_until("screen config", || configs(&socket).len() == 1).await;
        assert_eq!(configs(&socket)[0], serde_json::json!({"width":40,"height":30,"orientation":"portrait"}));
        // Opening sends the hardware-keyboard setting, which is not the person's input.
        assert_eq!(h.control.controller(BOT), BotComputerController::Bot);

        socket.send(0x03, serde_json::json!({"type":"begin","x":0.5,"y":0.5})).await;
        wait_until("controller person", || h.control.controller(BOT) == BotComputerController::Person).await;
        socket.send(0x03, serde_json::json!({"type":"end","x":0.5,"y":0.5})).await;
        socket.send(0x03, serde_json::json!({"type":"begin","x":0.75,"y":0.25})).await;
        socket.send(0x03, serde_json::json!({"type":"end","x":0.75,"y":0.25})).await;
        socket.send(0x06, serde_json::json!({"type":"down","usage":0x14})).await;
        socket.send(0x06, serde_json::json!({"type":"up","usage":0x14})).await;
        socket.send(BOT_COMPUTER_VIEWER_SCROLL_TAG, serde_json::json!({"x":0.75,"y":0.25,"dx":0,"dy":-40})).await;
        wait_until("the inputs reach the screen", || {
            h.screen.pointers.lock().unwrap().len() == 4 && h.screen.keys.lock().unwrap().len() == 2
        })
        .await;
        let pointers = h.screen.pointers.lock().unwrap().clone();
        assert_eq!(
            pointers,
            vec![
                PointerEvent { x: 30, y: 7, buttons: 1 },
                PointerEvent { x: 30, y: 7, buttons: 0 },
                PointerEvent { x: 30, y: 7, buttons: 8 },
                PointerEvent { x: 30, y: 7, buttons: 0 },
            ]
        );
        assert_eq!(
            *h.screen.keys.lock().unwrap(),
            vec![KeyEvent { keysym: 0x71, down: true }, KeyEvent { keysym: 0x71, down: false }]
        );
        socket.close().await;
    })
    .await;
}

/// ts: the hub's port is Aiden's own while it listens
#[tokio::test]
async fn the_hubs_port_is_aidens_own_while_it_listens() {
    let key = random_viewer_key();
    let screen_provider: ViewerScreenProvider = Arc::new(|_bot, _cancel| {
        Box::pin(async {
            Err(BotComputerError::new(
                aiden_bot_computers::types::BotComputerErrorCode::Cancelled,
                "no computer is running",
            ))
        })
    });
    let hub = start_bot_computer_viewer_hub(BotComputerViewerHubOptions::new(
        key,
        Arc::new(|_: &str| Vec::new()),
        screen_provider,
        Arc::new(BotComputerControlRegistry::new()),
        Arc::new(|_: &str| {}),
    ))
    .await
    .unwrap();
    let port = hub.port();
    assert!(aiden_mcp_oauth::loopback::aiden_loopback_ports().has(port));
    hub.close().await;
    assert!(!aiden_mcp_oauth::loopback::aiden_loopback_ports().has(port));
}
