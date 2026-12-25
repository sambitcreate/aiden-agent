//! Loopback Bot-computer viewer hub (`main/services/bot-computers/viewer-hub.ts`).
//!
//! A loopback HTTP/WebSocket server speaking the part of serve-sim's helper protocol the device
//! stream client uses with `preferMjpeg`: multipart JPEG screen streams and the input socket.

use aiden_core::{Clock as _, SystemClock};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};

use crate::bounded_process::CancelToken;
use crate::control::BotComputerControlRegistry;
use crate::keysyms::keysym_for_hid_usage;
use crate::rfb_screen::{BotComputerLiveScreen, LiveScreenUpdate};
use crate::shared::{BOT_COMPUTER_VIEWER_SCROLL_TAG, BotComputerController, BotComputerViewerGrant, DeviceStreamGrant};
use crate::types::{BotComputerError, BotComputerTakeOverSource, KeyEvent, PointerEvent};

/// The header main's proxy adds to every request; its value is a per-launch secret.
pub const BOT_COMPUTER_VIEWER_KEY_HEADER: &str = "x-aiden-viewer-key";
/// Input packets are tiny; anything larger is not the stream client.
pub const VIEWER_MAX_MESSAGE_BYTES: usize = 4_096;

const MSG_TOUCH: u8 = 0x03;
const MSG_KEY: u8 = 0x06;
const MSG_SCROLL: u8 = BOT_COMPUTER_VIEWER_SCROLL_TAG;
const TAG_SCREEN_CONFIG: u8 = 0x82;
const SCROLL_STEP_PX: f64 = 40.0;
const MAX_SCROLL_STEPS: i64 = 10;
const BUTTON_LEFT: u8 = 1;
const WHEEL_UP: u8 = 8;
const WHEEL_DOWN: u8 = 16;
const WHEEL_LEFT: u8 = 32;
const WHEEL_RIGHT: u8 = 64;
const MJPEG_BOUNDARY: &str = "frame";
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

static STREAM_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/vendor/serve-sim/helper/([^/]+)/stream\.mjpeg$").expect("stream path regex"));
static DEVICE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,128}$").expect("device id regex"));

/// Constant-time key comparison (SHA-256 + digest compare).
pub fn same_secret(expected: &str, actual: &str) -> bool {
    use sha2::{Digest as _, Sha256};
    let a = Sha256::digest(expected.as_bytes());
    let b = Sha256::digest(actual.as_bytes());
    a.iter().zip(b.iter()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Control port the hub reads (`Pick<BotComputerControl, "controller" | "takeOver" | "onChange">`).
pub trait ViewerControlPort: Send + Sync {
    fn controller(&self, bot_id: &str) -> BotComputerController;
    fn take_over(&self, bot_id: &str, by: BotComputerTakeOverSource);
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

impl ViewerControlPort for BotComputerControlRegistry {
    fn controller(&self, bot_id: &str) -> BotComputerController {
        BotComputerControlRegistry::controller(self, bot_id)
    }

    fn take_over(&self, bot_id: &str, by: BotComputerTakeOverSource) {
        BotComputerControlRegistry::take_over(self, bot_id, by);
    }

    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let unsubscribe = BotComputerControlRegistry::on_change(self, move |bot_id| listener(bot_id));
        Box::new(unsubscribe)
    }
}

/// The screen provider: the running computer's live screen; it must never start a computer.
pub type ViewerScreenProvider = Arc<
    dyn Fn(
            String,
            CancelToken,
        ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn BotComputerLiveScreen>, BotComputerError>> + Send>>
        + Send
        + Sync,
>;

/// Options for [`start_bot_computer_viewer_hub`] (`BotComputerViewerHubOptions`).
pub struct BotComputerViewerHubOptions {
    pub key: String,
    /// The Bots whose Computer tab may show a VM, first come first. Several may share one.
    pub bots_for_vm: Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>,
    pub screen: ViewerScreenProvider,
    pub control: Arc<dyn ViewerControlPort>,
    pub touch: Arc<dyn Fn(&str) + Send + Sync>,
    pub frame_interval_ms: u64,
    pub jpeg_quality: u8,
    pub max_frame_width: u32,
    pub keep_alive_ms: u64,
    pub input_touch_ms: u64,
    pub now_ms: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

impl BotComputerViewerHubOptions {
    pub fn new(
        key: impl Into<String>,
        bots_for_vm: Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>,
        screen: ViewerScreenProvider,
        control: Arc<dyn ViewerControlPort>,
        touch: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        Self {
            key: key.into(),
            bots_for_vm,
            screen,
            control,
            touch,
            frame_interval_ms: 100,
            jpeg_quality: 70,
            max_frame_width: 2_560,
            keep_alive_ms: 30_000,
            input_touch_ms: 5_000,
            now_ms: None,
            log: None,
        }
    }
}

/* ── HTTP parsing ── */

#[derive(Debug, Clone)]
pub(crate) struct HttpRequest {
    pub method: String,
    pub target: String,
    pub headers: BTreeMap<String, String>,
    pub head: Vec<u8>,
}

pub(crate) async fn read_http_request(stream: &mut TcpStream) -> Result<Option<HttpRequest>, ()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_bytes(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 128 * 1024 {
            return Err(());
        }
        let n = stream.read(&mut chunk).await.map_err(|_| ())?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let head = buf[header_end + 4..].to_vec();
    let mut lines = head_text.split("\r\n");
    let request_line = lines.next().ok_or(())?;
    let mut parts = request_line.split(' ');
    let method = parts.next().ok_or(())?.to_owned();
    let target = parts.next().ok_or(())?.to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let value = value.trim();
            headers
                .entry(key)
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(value);
                })
                .or_insert_with(|| value.to_owned());
        }
    }
    Ok(Some(HttpRequest { method, target, headers, head }))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

pub(crate) fn header<'a>(req: &'a HttpRequest, name: &str) -> Option<&'a str> {
    req.headers.get(name).map(String::as_str)
}

pub(crate) fn split_target(target: &str) -> (&str, Vec<(String, String)>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut params = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        params.push((percent_decode(key), percent_decode(value)));
    }
    (path, params)
}

/// One `application/x-www-form-urlencoded` component, as `URLSearchParams` reads it.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let digit = |index: usize| bytes.get(index).and_then(|byte| char::from(*byte).to_digit(16));
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (b'+', ..) => {
                out.push(b' ');
                i += 1;
            }
            (byte, ..) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &str,
) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

/* ── devices ── */

struct LatestFrame {
    part: Vec<u8>,
    version: u64,
}

struct FrameTimer {
    cancel: CancelToken,
}

struct Device {
    vm_name: String,
    /// The Bot this screen is shown and used for; see [`HubShared::active_bot`].
    bot_id: Mutex<String>,
    abort: CancelToken,
    screen: tokio::sync::Mutex<Option<Arc<dyn BotComputerLiveScreen>>>,
    mjpeg_clients: Mutex<HashMap<u64, Arc<MjpegClient>>>,
    inputs: Mutex<HashMap<u64, Arc<InputClient>>>,
    unwatch: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    dirty: AtomicBool,
    encoding: AtomicBool,
    last_frame_at: AtomicU64,
    frame_timer: Mutex<Option<FrameTimer>>,
    latest: Mutex<Option<LatestFrame>>,
    keep_alive: Mutex<Option<CancelToken>>,
    last_input_touch_at: AtomicU64,
    screen_ready: AtomicBool,
}

struct MjpegClient {
    notify: Notify,
}

struct InputShared {
    configured: Mutex<Option<(u16, u16)>>,
    point: Mutex<(u16, u16)>,
    buttons: Mutex<u8>,
    touching: AtomicBool,
    swallow_touch: AtomicBool,
    keys_down: Mutex<IndexMap<u32, u32>>,
    swallowed_keys: Mutex<HashSet<u32>>,
    scroll_remainder: Mutex<(f64, f64)>,
    closed: AtomicBool,
}

impl Default for InputShared {
    fn default() -> Self {
        Self {
            configured: Mutex::new(None),
            point: Mutex::new((0, 0)),
            buttons: Mutex::new(0),
            touching: AtomicBool::new(false),
            swallow_touch: AtomicBool::new(false),
            keys_down: Mutex::new(IndexMap::new()),
            swallowed_keys: Mutex::new(HashSet::new()),
            scroll_remainder: Mutex::new((0.0, 0.0)),
            closed: AtomicBool::new(false),
        }
    }
}

struct InputClient {
    shared: Arc<InputShared>,
    writer: Arc<tokio::sync::Mutex<OwnedWriteHalf>>,
    jobs: mpsc::UnboundedSender<InputJob>,
}

enum InputJob {
    Pointer { nx: f64, ny: f64, buttons: u8 },
    Wheel { nx: f64, ny: f64, vertical: i64, horizontal: i64 },
    Key { keysym: u32, down: bool },
    Release { keys: Vec<u32> },
}

pub(crate) struct HubShared {
    key: String,
    bots_for_vm: Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>,
    screen: ViewerScreenProvider,
    control: Arc<dyn ViewerControlPort>,
    touch: Arc<dyn Fn(&str) + Send + Sync>,
    frame_interval_ms: u64,
    jpeg_quality: u8,
    max_frame_width: u32,
    keep_alive_ms: u64,
    input_touch_ms: u64,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub(crate) port: AtomicU16,
    pub(crate) closed: AtomicBool,
    /// Fires on `close()`, for connections that have no device yet.
    ending: CancelToken,
    devices: Mutex<HashMap<String, Arc<Device>>>,
    next_client_id: AtomicU64,
}

impl HubShared {
    fn now(&self) -> u64 {
        (self.now_ms)()
    }

    fn log(&self, message: &str) {
        if let Some(log) = &self.log {
            log(message);
        }
    }

    fn viewer_count(&self, target: &Arc<Device>) -> usize {
        target.mjpeg_clients.lock().unwrap().len() + target.inputs.lock().unwrap().len()
    }

    fn close_vm(&self, vm_name: &str) {
        let device = self.devices.lock().unwrap().remove(vm_name);
        if let Some(device) = device {
            Self::end(&device);
        }
    }

    /// Ends a device that is no longer listed: its timers, its watch and every open connection.
    fn end(device: &Device) {
        device.abort.cancel();
        if let Some(timer) = device.frame_timer.lock().unwrap().take() {
            timer.cancel.cancel();
        }
        if let Some(keep) = device.keep_alive.lock().unwrap().take() {
            keep.cancel();
        }
        if let Some(unwatch) = device.unwatch.lock().unwrap().take() {
            unwatch();
        }
        for client in device.mjpeg_clients.lock().unwrap().values() {
            client.notify.notify_waiters();
        }
        for input in device.inputs.lock().unwrap().values() {
            input.shared.closed.store(true, Ordering::SeqCst);
        }
    }

    fn is_current(&self, device: &Arc<Device>) -> bool {
        self.devices.lock().unwrap().get(&device.vm_name).is_some_and(|current| Arc::ptr_eq(current, device))
    }

    fn device_for(&self, vm_name: &str) -> Option<Arc<Device>> {
        if !DEVICE_ID_RE.is_match(vm_name) {
            return None;
        }
        let bot_id = (self.bots_for_vm)(vm_name).into_iter().next()?;
        let mut devices = self.devices.lock().unwrap();
        // Bots that share a computer share its screen: one opening it never cuts off another.
        if let Some(existing) = devices.get(vm_name) {
            return Some(Arc::clone(existing));
        }
        // Checked under the lock `close()` empties the list with, so a request that was still being
        // read cannot bring a device back after it.
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        let created = Arc::new(Device {
            vm_name: vm_name.to_owned(),
            bot_id: Mutex::new(bot_id),
            abort: CancelToken::new(),
            screen: tokio::sync::Mutex::new(None),
            mjpeg_clients: Mutex::new(HashMap::new()),
            inputs: Mutex::new(HashMap::new()),
            unwatch: Mutex::new(None),
            dirty: AtomicBool::new(true),
            encoding: AtomicBool::new(false),
            last_frame_at: AtomicU64::new(0),
            frame_timer: Mutex::new(None),
            latest: Mutex::new(None),
            keep_alive: Mutex::new(None),
            last_input_touch_at: AtomicU64::new(0),
            screen_ready: AtomicBool::new(false),
        });
        devices.insert(vm_name.to_owned(), Arc::clone(&created));
        Some(created)
    }

    /// The Bot to act for: the one so far, or the next that may still show this computer.
    fn active_bot(&self, device: &Device) -> String {
        let bots = (self.bots_for_vm)(&device.vm_name);
        let mut bot_id = device.bot_id.lock().unwrap();
        if !bots.contains(&bot_id)
            && let Some(next) = bots.into_iter().next()
        {
            *bot_id = next;
        }
        bot_id.clone()
    }

    fn shows(&self, device: &Device, bot_id: &str) -> bool {
        *device.bot_id.lock().unwrap() == bot_id
            || (self.bots_for_vm)(&device.vm_name).iter().any(|shown| shown == bot_id)
    }

    fn person_has(&self, device: &Device) -> bool {
        self.control.controller(&self.active_bot(device)) == BotComputerController::Person
    }

    fn touch(&self, device: &Device) {
        (self.touch)(&self.active_bot(device));
    }

    fn devices_of(&self, bot_id: &str) -> Vec<Arc<Device>> {
        // Copied out first, so no lock is held while the owner is asked who shares a computer.
        let devices: Vec<Arc<Device>> = self.devices.lock().unwrap().values().cloned().collect();
        devices.into_iter().filter(|device| self.shows(device, bot_id)).collect()
    }

    fn viewers(&self, bot_id: &str) -> usize {
        self.devices_of(bot_id).iter().map(|device| self.viewer_count(device)).sum()
    }
}

async fn open_screen(shared: &Arc<HubShared>, device: &Arc<Device>) -> Result<Arc<dyn BotComputerLiveScreen>, String> {
    let mut guard = device.screen.lock().await;
    if let Some(screen) = guard.as_ref() {
        if !screen.closed() {
            device.screen_ready.store(true, Ordering::SeqCst);
            return Ok(Arc::clone(screen));
        }
        // The run this screen belonged to ended; its viewers reconnect to the next one.
        end_device(shared, device);
        return Err("The computer's screen was closed.".to_owned());
    }
    let opened = (shared.screen)(shared.active_bot(device), device.abort.clone()).await.map_err(|err| err.message)?;
    if opened.closed() {
        end_device(shared, device);
        return Err("The computer's screen was closed.".to_owned());
    }
    device.screen_ready.store(true, Ordering::SeqCst);
    *guard = Some(Arc::clone(&opened));
    Ok(opened)
}

fn end_device(shared: &Arc<HubShared>, device: &Arc<Device>) {
    if shared.is_current(device) {
        shared.close_vm(&device.vm_name);
    }
}

fn mjpeg_part(image: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.len() + 64);
    out.extend_from_slice(
        format!("--{MJPEG_BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", image.len()).as_bytes(),
    );
    out.extend_from_slice(image);
    out.extend_from_slice(b"\r\n");
    out
}

fn ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let length = payload.len();
    let mut out = Vec::with_capacity(payload.len() + 10);
    if length < 126 {
        out.push(0x80 | opcode);
        out.push(length as u8);
    } else {
        out.push(0x80 | opcode);
        out.push(126);
        out.push(((length >> 8) & 0xff) as u8);
        out.push((length & 0xff) as u8);
    }
    out.extend_from_slice(payload);
    out
}

fn close_frame(code: u16) -> Vec<u8> {
    ws_frame(0x8, &code.to_be_bytes())
}

fn screen_config(width: u16, height: u16) -> Vec<u8> {
    let text = serde_json::to_string(&json!({ "width": width, "height": height, "orientation": "portrait" }))
        .unwrap_or_default();
    let mut payload = Vec::with_capacity(text.len() + 1);
    payload.push(TAG_SCREEN_CONFIG);
    payload.extend_from_slice(text.as_bytes());
    ws_frame(0x2, &payload)
}

enum ParsedFrame {
    NeedMore,
    Error(u16),
    Frame { opcode: u8, payload: Vec<u8>, consumed: usize },
}

fn read_frame(buffer: &[u8]) -> ParsedFrame {
    if buffer.len() < 2 {
        return ParsedFrame::NeedMore;
    }
    let fin = (buffer[0] & 0x80) != 0;
    let reserved = buffer[0] & 0x70;
    let opcode = buffer[0] & 0x0f;
    let masked = (buffer[1] & 0x80) != 0;
    let mut length = (buffer[1] & 0x7f) as usize;
    let mut offset = 2usize;
    if reserved != 0 || !masked {
        return ParsedFrame::Error(1002);
    }
    if !fin || opcode == 0 {
        return ParsedFrame::Error(1003);
    }
    if length == 127 {
        return ParsedFrame::Error(1009);
    }
    if length == 126 {
        if buffer.len() < 4 {
            return ParsedFrame::NeedMore;
        }
        length = u16::from_be_bytes([buffer[2], buffer[3]]) as usize;
        offset = 4;
    }
    if length > VIEWER_MAX_MESSAGE_BYTES {
        return ParsedFrame::Error(1009);
    }
    if buffer.len() < offset + 4 + length {
        return ParsedFrame::NeedMore;
    }
    let mask = &buffer[offset..offset + 4];
    let mut payload = buffer[offset + 4..offset + 4 + length].to_vec();
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[index % 4];
    }
    ParsedFrame::Frame { opcode, payload, consumed: offset + 4 + length }
}

fn parse_json(payload: &[u8]) -> Option<serde_json::Map<String, Value>> {
    if payload.len() < 2 {
        return None;
    }
    let value: Value = serde_json::from_slice(&payload[1..]).ok()?;
    value.as_object().cloned()
}

fn unit(value: Option<&Value>) -> Option<f64> {
    let number = value?.as_f64()?;
    if number.is_finite() { Some(number.clamp(0.0, 1.0)) } else { None }
}

fn finite(value: Option<&Value>, limit: f64) -> Option<f64> {
    let number = value?.as_f64()?;
    if number.is_finite() { Some(number.clamp(-limit, limit)) } else { None }
}

fn send_config_task(input: Arc<InputClient>, width: u16, height: u16) {
    tokio::spawn(async move {
        send_config(&input, width, height).await;
    });
}

async fn send_config(input: &Arc<InputClient>, width: u16, height: u16) {
    {
        let mut configured = input.shared.configured.lock().unwrap();
        if *configured == Some((width, height)) {
            return;
        }
        *configured = Some((width, height));
    }
    if input.shared.closed.load(Ordering::SeqCst) {
        return;
    }
    let frame = screen_config(width, height);
    let mut writer = input.writer.lock().await;
    let _ = writer.write_all(&frame).await;
    let _ = writer.flush().await;
}

fn viewers_changed(device: &Arc<Device>, shared: &Arc<HubShared>) {
    if shared.viewer_count(device) > 0 {
        let first = {
            let mut keep = device.keep_alive.lock().unwrap();
            if keep.is_none() { Some(keep.insert(CancelToken::new()).clone()) } else { None }
        };
        if let Some(token) = first {
            shared.touch(device);
            let (device, shared) = (Arc::clone(device), Arc::clone(shared));
            let interval = shared.keep_alive_ms.max(1);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(interval)) => shared.touch(&device),
                        () = token.cancelled() => break,
                    }
                }
            });
        }
        return;
    }
    if let Some(token) = device.keep_alive.lock().unwrap().take() {
        token.cancel();
    }
    if let Some(timer) = device.frame_timer.lock().unwrap().take() {
        timer.cancel.cancel();
    }
    if let Some(unwatch) = device.unwatch.lock().unwrap().take() {
        unwatch();
    }
    *device.latest.lock().unwrap() = None;
    device.dirty.store(true, Ordering::SeqCst);
    shared.touch(device);
}

fn watch_device(device: &Arc<Device>, shared: &Arc<HubShared>, screen: &Arc<dyn BotComputerLiveScreen>) {
    if device.unwatch.lock().unwrap().is_some() {
        return;
    }
    let weak_device = Arc::downgrade(device);
    let weak_shared = Arc::downgrade(shared);
    let listener: Arc<dyn Fn(LiveScreenUpdate) + Send + Sync> = Arc::new(move |update: LiveScreenUpdate| {
        let (Some(device), Some(shared)) = (weak_device.upgrade(), weak_shared.upgrade()) else {
            return;
        };
        device.dirty.store(true, Ordering::SeqCst);
        let inputs: Vec<Arc<InputClient>> = device.inputs.lock().unwrap().values().cloned().collect();
        for input in inputs {
            send_config_task(input, update.width, update.height);
        }
        schedule_frame(Arc::clone(&device), Arc::clone(&shared));
    });
    let unwatch = screen.watch_live(listener);
    *device.unwatch.lock().unwrap() = Some(unwatch);
}

fn schedule_frame(device: Arc<Device>, shared: Arc<HubShared>) {
    if shared.closed.load(Ordering::SeqCst)
        || device.encoding.load(Ordering::SeqCst)
        || device.frame_timer.lock().unwrap().is_some()
        || device.mjpeg_clients.lock().unwrap().is_empty()
        || !device.dirty.load(Ordering::SeqCst)
    {
        return;
    }
    let now = shared.now();
    let last = device.last_frame_at.load(Ordering::SeqCst);
    let wait = (last + shared.frame_interval_ms).saturating_sub(now);
    let cancel = CancelToken::new();
    *device.frame_timer.lock().unwrap() = Some(FrameTimer { cancel: cancel.clone() });
    let token = cancel.clone();
    tokio::spawn(async move {
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(wait)) => {}
            () = token.cancelled() => return,
        }
        on_frame_timer(device, shared).await;
    });
}

async fn on_frame_timer(device: Arc<Device>, shared: Arc<HubShared>) {
    {
        let mut timer = device.frame_timer.lock().unwrap();
        *timer = None;
    }
    if device.mjpeg_clients.lock().unwrap().is_empty() || !device.screen_ready.load(Ordering::SeqCst) {
        return;
    }
    device.dirty.store(false, Ordering::SeqCst);
    device.encoding.store(true, Ordering::SeqCst);
    device.last_frame_at.store(shared.now(), Ordering::SeqCst);
    let result: Result<(), String> = async {
        let screen = open_screen(&shared, &device).await?;
        let frame = screen.jpeg(shared.jpeg_quality, shared.max_frame_width).await?;
        let latest_version = device.latest.lock().unwrap().as_ref().map(|l| l.version);
        if latest_version != Some(frame.version) {
            *device.latest.lock().unwrap() =
                Some(LatestFrame { part: mjpeg_part(&frame.image), version: frame.version });
            let clients: Vec<Arc<MjpegClient>> = device.mjpeg_clients.lock().unwrap().values().cloned().collect();
            for client in clients {
                client.notify.notify_waiters();
            }
        }
        Ok(())
    }
    .await;
    if let Err(err) = result
        && !device.mjpeg_clients.lock().unwrap().is_empty()
    {
        shared.log(&format!("A Bot computer frame could not be encoded. {err}"));
    }
    device.encoding.store(false, Ordering::SeqCst);
    schedule_frame(device, shared);
}

/* ── hub server ── */

/// Loopback Bot-computer viewer hub (`BotComputerViewerHub`).
pub struct BotComputerViewerHub {
    shared: Arc<HubShared>,
    origin: String,
    accept_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    registration: Mutex<Option<aiden_mcp_oauth::loopback::PortRegistration>>,
    unsubscribe: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl BotComputerViewerHub {
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn port(&self) -> u16 {
        self.shared.port.load(Ordering::SeqCst)
    }

    pub fn viewers(&self, bot_id: &str) -> usize {
        self.shared.viewers(bot_id)
    }

    pub fn close_vm(&self, vm_name: &str) {
        self.shared.close_vm(vm_name);
    }

    pub async fn close(&self) {
        if self.shared.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(unsubscribe) = self.unsubscribe.lock().unwrap().take() {
            unsubscribe();
        }
        self.shared.ending.cancel();
        let vm_names: Vec<String> = self.shared.devices.lock().unwrap().keys().cloned().collect();
        for vm_name in vm_names {
            self.shared.close_vm(&vm_name);
        }
        let handle = self.accept_task.lock().unwrap().take();
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
        let _ = self.registration.lock().unwrap().take();
    }
}

/// Start the hub on loopback (`startBotComputerViewerHub`).
pub async fn start_bot_computer_viewer_hub(
    options: BotComputerViewerHubOptions,
) -> Result<BotComputerViewerHub, String> {
    let listener = aiden_core::spawn_lock::bind_nonblocking(("127.0.0.1", 0))
        .and_then(TcpListener::from_std)
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let registration = aiden_mcp_oauth::loopback::register_listening_port(port);
    let now_ms = options.now_ms.unwrap_or_else(|| {
        let clock = SystemClock::default();
        Arc::new(move || clock.now_ms().max(0) as u64)
    });
    let shared = Arc::new(HubShared {
        key: options.key,
        bots_for_vm: options.bots_for_vm,
        screen: options.screen,
        control: options.control,
        touch: options.touch,
        frame_interval_ms: options.frame_interval_ms,
        jpeg_quality: options.jpeg_quality,
        max_frame_width: options.max_frame_width,
        keep_alive_ms: options.keep_alive_ms,
        input_touch_ms: options.input_touch_ms,
        now_ms,
        log: options.log,
        port: AtomicU16::new(port),
        closed: AtomicBool::new(false),
        ending: CancelToken::new(),
        devices: Mutex::new(HashMap::new()),
        next_client_id: AtomicU64::new(1),
    });
    let weak = Arc::downgrade(&shared);
    let control = Arc::clone(&shared.control);
    let unsubscribe = control.on_change(Arc::new(move |bot_id| {
        let Some(shared) = weak.upgrade() else {
            return;
        };
        if shared.control.controller(bot_id) != BotComputerController::Bot {
            return;
        }
        for device in shared.devices_of(bot_id) {
            let inputs: Vec<Arc<InputClient>> = device.inputs.lock().unwrap().values().cloned().collect();
            for input in inputs {
                release_held(&device, &input, &shared);
            }
        }
    }));
    let accept_shared = Arc::downgrade(&shared);
    let accept_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                // Out of file descriptors, or a peer that left first: the hub itself is fine.
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Some(shared) = accept_shared.upgrade() else {
                break;
            };
            if shared.closed.load(Ordering::SeqCst) {
                break;
            }
            tokio::spawn(async move {
                handle_connection(stream, shared).await;
            });
        }
    });
    Ok(BotComputerViewerHub {
        origin: format!("http://127.0.0.1:{port}"),
        shared,
        accept_task: Mutex::new(Some(accept_task)),
        registration: Mutex::new(Some(registration)),
        unsubscribe: Mutex::new(Some(unsubscribe)),
    })
}

fn forbidden(req: &HttpRequest, shared: &HubShared) -> bool {
    let key = header(req, BOT_COMPUTER_VIEWER_KEY_HEADER);
    if !key.is_some_and(|actual| same_secret(&shared.key, actual)) {
        return true;
    }
    let port = shared.port.load(Ordering::SeqCst);
    if header(req, "host") != Some(format!("127.0.0.1:{port}").as_str()) {
        return true;
    }
    matches!(header(req, "origin"), Some(origin) if origin != format!("http://127.0.0.1:{port}"))
}

async fn handle_connection(mut stream: TcpStream, shared: Arc<HubShared>) {
    let request = tokio::select! {
        request = read_http_request(&mut stream) => request,
        () = shared.ending.cancelled() => return,
    };
    let Ok(Some(req)) = request else {
        return;
    };
    let upgrade = header(&req, "upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if upgrade {
        handle_upgrade(stream, req, shared).await;
    } else {
        handle_http(stream, req, shared).await;
    }
}

async fn handle_http(mut stream: TcpStream, req: HttpRequest, shared: Arc<HubShared>) {
    if forbidden(&req, &shared) {
        write_http_response(&mut stream, 403, "Forbidden", "text/plain; charset=utf-8", "Forbidden").await;
        return;
    }
    if req.method != "GET" && req.method != "HEAD" {
        write_http_response(&mut stream, 405, "Method Not Allowed", "text/plain; charset=utf-8", "Method Not Allowed")
            .await;
        return;
    }
    let (raw_path, _) = split_target(&req.target);
    let vm_match = STREAM_PATH_RE.captures(raw_path).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned());
    let Some(device) = vm_match.and_then(|vm| shared.device_for(&vm)) else {
        write_http_response(&mut stream, 404, "Not Found", "text/plain; charset=utf-8", "Not Found").await;
        return;
    };
    let screen = match open_screen(&shared, &device).await {
        Ok(screen) => screen,
        Err(err) => {
            shared.log(&format!("The Bot computer's screen could not be opened for the viewer. {err}"));
            write_http_response(
                &mut stream,
                503,
                "Service Unavailable",
                "text/plain; charset=utf-8",
                "The computer's screen isn't available.",
            )
            .await;
            return;
        }
    };
    if !shared.is_current(&device) {
        write_http_response(
            &mut stream,
            503,
            "Service Unavailable",
            "text/plain; charset=utf-8",
            "The computer's screen isn't available.",
        )
        .await;
        return;
    }
    let headers = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: multipart/x-mixed-replace; boundary={MJPEG_BOUNDARY}\r\ncache-control: no-store, no-transform\r\nconnection: close\r\n\r\n"
    );
    if stream.write_all(headers.as_bytes()).await.is_err() || stream.flush().await.is_err() {
        return;
    }
    if req.method == "HEAD" {
        let _ = stream.shutdown().await;
        return;
    }
    let (mut reader, mut writer) = stream.into_split();
    let client_id = shared.next_client_id.fetch_add(1, Ordering::SeqCst);
    let client = Arc::new(MjpegClient { notify: Notify::new() });
    device.mjpeg_clients.lock().unwrap().insert(client_id, Arc::clone(&client));
    viewers_changed(&device, &shared);
    watch_device(&device, &shared, &screen);
    // A new viewer sees the current picture at once when nothing has changed since it was taken;
    // an older one is skipped and the next frame is asked for instead.
    let mut sent_version = {
        let latest = device.latest.lock().unwrap().as_ref().map(|latest| latest.version);
        if latest == Some(screen.version()) {
            None
        } else {
            device.dirty.store(true, Ordering::SeqCst);
            latest
        }
    };
    schedule_frame(Arc::clone(&device), Arc::clone(&shared));
    let mut buf = [0u8; 256];
    loop {
        if device.abort.is_cancelled() || shared.closed.load(Ordering::SeqCst) {
            break;
        }
        let next = device.latest.lock().unwrap().as_ref().map(|l| (l.version, l.part.clone()));
        if let Some((version, part)) = next
            && sent_version != Some(version)
        {
            sent_version = Some(version);
            // A viewer that stopped reading can block this write for good; the computer stopping or
            // the hub closing still ends the stream.
            tokio::select! {
                sent = writer.write_all(&part) => if sent.is_err() { break },
                () = device.abort.cancelled() => break,
            }
            continue;
        }
        let notified = client.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let again = device.latest.lock().unwrap().as_ref().map(|l| l.version);
        if again.is_some() && again != sent_version {
            continue;
        }
        tokio::select! {
            () = notified => {}
            () = device.abort.cancelled() => break,
            res = reader.read(&mut buf) => {
                match res {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    }
    device.mjpeg_clients.lock().unwrap().remove(&client_id);
    viewers_changed(&device, &shared);
    let _ = writer.shutdown().await;
}

async fn refuse_upgrade_async(stream: &mut TcpStream, status: u16, reason: &str) {
    let response = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn handle_upgrade(mut stream: TcpStream, req: HttpRequest, shared: Arc<HubShared>) {
    if forbidden(&req, &shared) {
        refuse_upgrade_async(&mut stream, 403, "Forbidden").await;
        return;
    }
    if req.method != "GET" || !header(&req, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket")) {
        refuse_upgrade_async(&mut stream, 400, "Bad Request").await;
        return;
    }
    let Some(ws_key) = header(&req, "sec-websocket-key").map(str::to_owned) else {
        refuse_upgrade_async(&mut stream, 400, "Bad Request").await;
        return;
    };
    if header(&req, "sec-websocket-version") != Some("13") {
        refuse_upgrade_async(&mut stream, 400, "Bad Request").await;
        return;
    }
    let (raw_path, params) = split_target(&req.target);
    let devices_named: Vec<String> = params.iter().filter(|(k, _)| k == "device").map(|(_, v)| v.clone()).collect();
    let device = if raw_path == "/vendor/serve-sim/helper/ws" && devices_named.len() == 1 {
        shared.device_for(&devices_named[0])
    } else {
        None
    };
    let Some(device) = device else {
        refuse_upgrade_async(&mut stream, 404, "Not Found").await;
        return;
    };
    let screen = match open_screen(&shared, &device).await {
        Ok(screen) => screen,
        Err(err) => {
            shared.log(&format!("The Bot computer's screen could not be opened for input. {err}"));
            refuse_upgrade_async(&mut stream, 503, "Service Unavailable").await;
            return;
        }
    };
    if !shared.is_current(&device) {
        refuse_upgrade_async(&mut stream, 503, "Service Unavailable").await;
        return;
    }
    use base64::Engine as _;
    use sha1::{Digest as _, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(format!("{ws_key}{WS_GUID}").as_bytes());
    let accept = base64::engine::general_purpose::STANDARD.encode(hasher.finalize());
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if stream.write_all(handshake.as_bytes()).await.is_err() || stream.flush().await.is_err() {
        return;
    }
    let (mut reader, writer_half) = stream.into_split();
    let writer = Arc::new(tokio::sync::Mutex::new(writer_half));
    let input_state = Arc::new(InputShared::default());
    let (jobs_tx, jobs_rx) = mpsc::unbounded_channel();
    let input_id = shared.next_client_id.fetch_add(1, Ordering::SeqCst);
    let input = Arc::new(InputClient { shared: Arc::clone(&input_state), writer: Arc::clone(&writer), jobs: jobs_tx });
    device.inputs.lock().unwrap().insert(input_id, Arc::clone(&input));
    viewers_changed(&device, &shared);
    {
        let worker_device = Arc::clone(&device);
        let worker_shared = Arc::clone(&shared);
        let worker_state = Arc::clone(&input_state);
        tokio::spawn(async move {
            input_worker(worker_device, worker_shared, worker_state, jobs_rx).await;
        });
    }
    if let Some((width, height)) = screen.size_opt() {
        send_config(&input, width, height).await;
    }
    watch_device(&device, &shared, &screen);

    let mut buffer = req.head;
    let mut ended = false;
    loop {
        // Process all complete frames in the buffer.
        loop {
            match read_frame(&buffer) {
                ParsedFrame::NeedMore => {
                    if buffer.len() > VIEWER_MAX_MESSAGE_BYTES + 14 {
                        end_input(&input, Some(1009)).await;
                        ended = true;
                    }
                    break;
                }
                ParsedFrame::Error(code) => {
                    end_input(&input, Some(code)).await;
                    ended = true;
                    break;
                }
                ParsedFrame::Frame { opcode, payload, consumed } => {
                    buffer.drain(..consumed);
                    match opcode {
                        0x2 => handle_message(&device, &shared, &input_state, &input, &payload),
                        0x8 => {
                            end_input(&input, Some(1000)).await;
                            ended = true;
                            break;
                        }
                        0x9 => {
                            let pong = ws_frame(0xa, &payload);
                            let mut guard = input.writer.lock().await;
                            let _ = guard.write_all(&pong).await;
                            let _ = guard.flush().await;
                        }
                        0x1 | 0xa => {}
                        _ => {
                            end_input(&input, Some(1002)).await;
                            ended = true;
                            break;
                        }
                    }
                }
            }
        }
        if ended {
            break;
        }
        if device.abort.is_cancelled() || shared.closed.load(Ordering::SeqCst) {
            break;
        }
        let mut chunk = [0u8; 2048];
        tokio::select! {
            res = reader.read(&mut chunk) => {
                match res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                }
            }
            () = device.abort.cancelled() => break,
        }
    }
    if !ended {
        end_input(&input, None).await;
    }
    input_state.closed.store(true, Ordering::SeqCst);
    device.inputs.lock().unwrap().remove(&input_id);
    if shared.is_current(&device) && shared.person_has(&device) {
        release_held(&device, &input, &shared);
    }
    viewers_changed(&device, &shared);
}

async fn end_input(input: &Arc<InputClient>, code: Option<u16>) {
    if input.shared.closed.swap(true, Ordering::SeqCst) {
        return;
    }
    let mut writer = input.writer.lock().await;
    if let Some(code) = code {
        let frame = close_frame(code);
        let _ = writer.write_all(&frame).await;
        let _ = writer.flush().await;
    }
    let _ = writer.shutdown().await;
}

fn release_held(device: &Arc<Device>, input: &Arc<InputClient>, shared: &Arc<HubShared>) {
    let keys: Vec<u32> = {
        let mut keys_down = input.shared.keys_down.lock().unwrap();
        let keys: Vec<u32> = keys_down.values().rev().copied().collect();
        keys_down.clear();
        keys
    };
    input.shared.touching.store(false, Ordering::SeqCst);
    input.shared.swallow_touch.store(false, Ordering::SeqCst);
    input.shared.swallowed_keys.lock().unwrap().clear();
    *input.shared.scroll_remainder.lock().unwrap() = (0.0, 0.0);
    let _ = device;
    let _ = shared;
    let _ = input.jobs.send(InputJob::Release { keys });
}

fn person_drives(device: &Arc<Device>, shared: &Arc<HubShared>) -> bool {
    if shared.person_has(device) {
        return true;
    }
    shared.control.take_over(&shared.active_bot(device), BotComputerTakeOverSource::Input);
    false
}

fn input_touched(device: &Arc<Device>, shared: &Arc<HubShared>) {
    let at = shared.now();
    let last = device.last_input_touch_at.load(Ordering::SeqCst);
    if at.saturating_sub(last) < shared.input_touch_ms {
        return;
    }
    device.last_input_touch_at.store(at, Ordering::SeqCst);
    shared.touch(device);
}

fn handle_message(
    device: &Arc<Device>,
    shared: &Arc<HubShared>,
    input: &Arc<InputShared>,
    client: &Arc<InputClient>,
    payload: &[u8],
) {
    if payload.len() < 2 {
        return;
    }
    let tag = payload[0];
    if tag != MSG_TOUCH && tag != MSG_KEY && tag != MSG_SCROLL {
        return;
    }
    let Some(body) = parse_json(payload) else {
        return;
    };
    if !device.screen_ready.load(Ordering::SeqCst) {
        return;
    }
    input_touched(device, shared);
    if tag == MSG_TOUCH {
        let phase = body.get("type").and_then(Value::as_str);
        let Some(x) = unit(body.get("x")) else {
            return;
        };
        let Some(y) = unit(body.get("y")) else {
            return;
        };
        if !matches!(phase, Some("begin") | Some("move") | Some("end")) {
            return;
        }
        if phase == Some("begin") {
            if !person_drives(device, shared) {
                input.swallow_touch.store(true, Ordering::SeqCst);
                input.touching.store(false, Ordering::SeqCst);
                return;
            }
            input.swallow_touch.store(false, Ordering::SeqCst);
            input.touching.store(true, Ordering::SeqCst);
        } else if input.swallow_touch.load(Ordering::SeqCst) {
            if phase == Some("end") {
                input.swallow_touch.store(false, Ordering::SeqCst);
            }
            return;
        } else if !input.touching.load(Ordering::SeqCst) || !shared.person_has(device) {
            input.touching.store(false, Ordering::SeqCst);
            return;
        } else if phase == Some("end") {
            input.touching.store(false, Ordering::SeqCst);
        }
        let buttons = if phase == Some("end") { 0 } else { BUTTON_LEFT };
        let _ = client.jobs.send(InputJob::Pointer { nx: x, ny: y, buttons });
        return;
    }
    if tag == MSG_KEY {
        let phase = body.get("type").and_then(Value::as_str);
        let usage_value = body.get("usage").and_then(Value::as_f64);
        let Some(usage_f) = usage_value else {
            return;
        };
        if !usage_f.is_finite() || usage_f.fract() != 0.0 || usage_f < 0.0 {
            return;
        }
        let usage = usage_f as u32;
        if !matches!(phase, Some("down") | Some("up")) {
            return;
        }
        let Some(keysym) = keysym_for_hid_usage(usage) else {
            return;
        };
        if phase == Some("down") {
            if input.keys_down.lock().unwrap().contains_key(&usage) {
                return;
            }
            if !person_drives(device, shared) {
                input.swallowed_keys.lock().unwrap().insert(usage);
                return;
            }
            input.keys_down.lock().unwrap().insert(usage, keysym);
            let _ = client.jobs.send(InputJob::Key { keysym, down: true });
            return;
        }
        if input.swallowed_keys.lock().unwrap().remove(&usage) {
            return;
        }
        if input.keys_down.lock().unwrap().shift_remove(&usage).is_none() {
            return;
        }
        let _ = client.jobs.send(InputJob::Key { keysym, down: false });
        return;
    }
    // Scroll packet.
    let Some(x) = unit(body.get("x")) else {
        return;
    };
    let Some(y) = unit(body.get("y")) else {
        return;
    };
    let Some(dx) = finite(body.get("dx"), 10_000.0) else {
        return;
    };
    let Some(dy) = finite(body.get("dy"), 10_000.0) else {
        return;
    };
    if !person_drives(device, shared) {
        return;
    }
    let (vertical, horizontal) = {
        let mut rem = input.scroll_remainder.lock().unwrap();
        rem.0 += dx;
        rem.1 += dy;
        let x_steps = (rem.0 / SCROLL_STEP_PX).trunc();
        rem.0 -= x_steps * SCROLL_STEP_PX;
        let y_steps = (rem.1 / SCROLL_STEP_PX).trunc();
        rem.1 -= y_steps * SCROLL_STEP_PX;
        (
            y_steps.clamp(-(MAX_SCROLL_STEPS as f64), MAX_SCROLL_STEPS as f64) as i64,
            x_steps.clamp(-(MAX_SCROLL_STEPS as f64), MAX_SCROLL_STEPS as f64) as i64,
        )
    };
    if vertical == 0 && horizontal == 0 {
        return;
    }
    let _ = client.jobs.send(InputJob::Wheel { nx: x, ny: y, vertical, horizontal });
}

async fn input_worker(
    device: Arc<Device>,
    shared: Arc<HubShared>,
    input: Arc<InputShared>,
    mut jobs: mpsc::UnboundedReceiver<InputJob>,
) {
    while let Some(job) = jobs.recv().await {
        if !shared.is_current(&device) {
            continue;
        }
        if let Err(error) = run_input(&shared, &device, &input, job).await {
            shared.log(&format!("The person's input did not reach the Bot computer. {error}"));
        }
    }
}

async fn run_input(
    shared: &Arc<HubShared>,
    device: &Arc<Device>,
    input: &InputShared,
    job: InputJob,
) -> Result<(), String> {
    let screen = open_screen(shared, device).await?;
    let pointer = |x: u16, y: u16, buttons: u8| screen.pointer_with_cancel(PointerEvent { x, y, buttons }, None);
    // The viewer's 0..1 point in the picture's pixels, remembered for the next release.
    let place = |nx: f64, ny: f64| {
        let (width, height) = screen.size_opt()?;
        let pixel = |at: f64, size: u16| {
            ((at * f64::from(size)).floor() as i64).clamp(0, i64::from(size.saturating_sub(1))) as u16
        };
        let point = (pixel(nx, width), pixel(ny, height));
        *input.point.lock().unwrap() = point;
        Some(point)
    };
    match job {
        InputJob::Pointer { nx, ny, buttons } => {
            let Some((x, y)) = place(nx, ny) else {
                return Ok(());
            };
            *input.buttons.lock().unwrap() = buttons;
            pointer(x, y, buttons).await?;
        }
        InputJob::Key { keysym, down } => screen.key_with_cancel(KeyEvent { keysym, down }, None).await?,
        InputJob::Wheel { nx, ny, vertical, horizontal } => {
            let Some((x, y)) = place(nx, ny) else {
                return Ok(());
            };
            let base = *input.buttons.lock().unwrap();
            for (mask, count) in [
                (if vertical < 0 { WHEEL_UP } else { WHEEL_DOWN }, vertical.abs()),
                (if horizontal < 0 { WHEEL_LEFT } else { WHEEL_RIGHT }, horizontal.abs()),
            ] {
                for _ in 0..count {
                    pointer(x, y, base | mask).await?;
                    pointer(x, y, base).await?;
                }
            }
        }
        InputJob::Release { keys } => {
            let held = std::mem::take(&mut *input.buttons.lock().unwrap());
            if held != 0 {
                let (x, y) = *input.point.lock().unwrap();
                pointer(x, y, 0).await?;
            }
            for keysym in keys {
                screen.key_with_cancel(KeyEvent { keysym, down: false }, None).await?;
            }
        }
    }
    Ok(())
}

/// Viewer grant coordinator port (`ViewerGrantHost` in handlers).
#[async_trait::async_trait]
pub trait ViewerGrantHost: Send + Sync {
    async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError>;
}

/// Mint a grant token (base64url 32 random bytes).
pub fn random_grant_token() -> String {
    use base64::Engine as _;
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).expect("the system random source");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
}

/// Random per-launch viewer key.
pub fn random_viewer_key() -> String {
    random_grant_token()
}

/// Build a `DeviceStreamGrant` at `origin` (`mintGrant`).
pub fn mint_device_stream_grant(origin: &str, now_ms: u64, ttl_ms: u64) -> DeviceStreamGrant {
    DeviceStreamGrant { origin: origin.to_owned(), token: random_grant_token(), expires_at: now_ms + ttl_ms }
}
