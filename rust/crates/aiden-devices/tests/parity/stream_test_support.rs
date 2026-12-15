//! Deterministic fakes for the stream client parity tests: manual clock and timers, stream bodies,
//! WebSockets, video decoders, MJPEG images and the injectable `StreamRuntime`.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_devices::client::DeviceScreen;
use aiden_devices::client::{
    AbortSignal, BodyReadCallback, CanvasImage, CloseHandler, DecoderRef, DeviceFrameSink, DeviceStreamEvents,
    EncodedChunk, EncodedChunkType, ErrorHandler, MessageHandler, MjpegImage, MjpegImageEvent, OpenHandler,
    SOCKET_OPEN, SocketMessage, SocketSend, StreamBody, StreamResponse, StreamRuntime, StreamSocket,
    VideoDecoderConfig, VideoDecoderLike,
};

#[derive(Clone)]
pub struct FakeClock {
    pub now: Rc<Cell<f64>>,
    next: Rc<Cell<u64>>,
    timers: Rc<RefCell<BTreeMap<u64, (f64, Box<dyn FnOnce()>)>>>,
}

impl FakeClock {
    pub fn new() -> Self {
        Self {
            now: Rc::new(Cell::new(0.0)),
            next: Rc::new(Cell::new(1)),
            timers: Rc::new(RefCell::new(BTreeMap::new())),
        }
    }
    pub fn set_timeout(&self, callback: Box<dyn FnOnce()>, ms: f64) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        let at = self.now.get() + ms;
        self.timers.borrow_mut().insert(id, (at, callback));
        id
    }
    pub fn clear_timeout(&self, id: u64) {
        self.timers.borrow_mut().remove(&id);
    }
    pub fn advance(&self, ms: f64) {
        let end = self.now.get() + ms;
        loop {
            let next = {
                let mut timers = self.timers.borrow_mut();
                let id = timers
                    .iter()
                    .filter(|(_, (at, _))| *at <= end)
                    .min_by(|a, b| a.1.0.partial_cmp(&b.1.0).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(b.0)))
                    .map(|(id, _)| *id);
                id.map(|id| {
                    let (at, callback) = timers.remove(&id).expect("due timer");
                    (at, callback)
                })
            };
            let Some((at, callback)) = next else { break };
            self.now.set(at);
            callback();
        }
        self.now.set(end);
    }
    pub fn pending(&self) -> usize {
        self.timers.borrow().len()
    }
    pub fn now(&self) -> f64 {
        self.now.get()
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Default)]
struct StreamBodyState {
    chunks: Vec<Vec<u8>>,
    pending: Option<Box<dyn FnOnce(Result<Option<Vec<u8>>, String>)>>,
    eof: bool,
    error: Option<String>,
    cancelled: bool,
}

#[derive(Clone)]
pub struct FakeStreamBody {
    state: Rc<RefCell<StreamBodyState>>,
}

impl FakeStreamBody {
    pub fn new() -> Self {
        Self { state: Rc::new(RefCell::new(StreamBodyState::default())) }
    }
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let body = Self::new();
        {
            let mut state = body.state.borrow_mut();
            state.chunks.push(bytes);
            state.eof = true;
        }
        body
    }
    pub fn push(&self, bytes: Vec<u8>) {
        let pending = {
            let mut state = self.state.borrow_mut();
            state.chunks.push(bytes);
            state.pending.take()
        };
        if let Some(callback) = pending {
            let next = {
                let mut state = self.state.borrow_mut();
                if let Some(chunk) = state.chunks.first().cloned() {
                    state.chunks.remove(0);
                    Some(chunk)
                } else {
                    None
                }
            };
            if let Some(chunk) = next {
                callback(Ok(Some(chunk)));
            }
        }
    }
    pub fn end(&self) {
        let pending = {
            let mut state = self.state.borrow_mut();
            state.eof = true;
            state.pending.take()
        };
        if let Some(callback) = pending {
            callback(Ok(None));
        }
    }
    pub fn error(&self, message: &str) {
        let pending = {
            let mut state = self.state.borrow_mut();
            state.error = Some(message.to_string());
            state.pending.take()
        };
        if let Some(callback) = pending {
            callback(Err(message.to_string()));
        }
    }
    pub fn cancelled(&self) -> bool {
        self.state.borrow().cancelled
    }
}

impl StreamBody for FakeStreamBody {
    fn read(&mut self, callback: BodyReadCallback) {
        let mut state = self.state.borrow_mut();
        if let Some(error) = state.error.clone() {
            drop(state);
            callback(Err(error));
            return;
        }
        if !state.chunks.is_empty() {
            let chunk = state.chunks.remove(0);
            drop(state);
            callback(Ok(Some(chunk)));
            return;
        }
        if state.eof {
            drop(state);
            callback(Ok(None));
            return;
        }
        state.pending = Some(callback);
    }
    fn cancel(&mut self, callback: Box<dyn FnOnce()>) {
        self.state.borrow_mut().cancelled = true;
        callback();
    }
}

pub struct FakeSocketState {
    pub url: String,
    pub ready_state: Cell<i32>,
    pub sent: RefCell<Vec<SocketSend>>,
    pub closed: Cell<bool>,
    on_open: RefCell<Option<OpenHandler>>,
    on_message: RefCell<Option<MessageHandler>>,
    on_close: RefCell<Option<CloseHandler>>,
    on_error: RefCell<Option<ErrorHandler>>,
}

#[derive(Clone)]
pub struct FakeSocket {
    pub state: Rc<FakeSocketState>,
}

struct FakeSocketImpl {
    state: Rc<FakeSocketState>,
}

impl StreamSocket for FakeSocketImpl {
    fn ready_state(&self) -> i32 {
        self.state.ready_state.get()
    }
    fn set_binary_type_arraybuffer(&mut self) {}
    fn send(&mut self, data: SocketSend) {
        self.state.sent.borrow_mut().push(data);
    }
    fn close(&mut self) {
        self.state.closed.set(true);
        self.state.ready_state.set(3);
    }
    fn set_on_open(&mut self, handler: Option<OpenHandler>) {
        *self.state.on_open.borrow_mut() = handler;
    }
    fn set_on_message(&mut self, handler: Option<MessageHandler>) {
        *self.state.on_message.borrow_mut() = handler;
    }
    fn set_on_close(&mut self, handler: Option<CloseHandler>) {
        *self.state.on_close.borrow_mut() = handler;
    }
    fn set_on_error(&mut self, handler: Option<ErrorHandler>) {
        *self.state.on_error.borrow_mut() = handler;
    }
}

pub type SocketHandle = Rc<RefCell<dyn StreamSocket>>;

impl FakeSocket {
    pub fn new(url: &str) -> (Self, SocketHandle) {
        let state = Rc::new(FakeSocketState {
            url: url.to_string(),
            ready_state: Cell::new(0),
            sent: RefCell::new(Vec::new()),
            closed: Cell::new(false),
            on_open: RefCell::new(None),
            on_message: RefCell::new(None),
            on_close: RefCell::new(None),
            on_error: RefCell::new(None),
        });
        let handle: SocketHandle = Rc::new(RefCell::new(FakeSocketImpl { state: state.clone() }));
        (Self { state }, handle)
    }
    pub fn url(&self) -> String {
        self.state.url.clone()
    }
    pub fn ready_state(&self) -> i32 {
        self.state.ready_state.get()
    }
    pub fn sent(&self) -> Vec<SocketSend> {
        self.state.sent.borrow().clone()
    }
    pub fn closed(&self) -> bool {
        self.state.closed.get()
    }
    pub fn open(&self) {
        self.state.ready_state.set(SOCKET_OPEN);
        let handler = self.state.on_open.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
    pub fn drop_socket(&self, code: u16, reason: &str) {
        self.state.ready_state.set(3);
        let handler = self.state.on_close.borrow().clone();
        if let Some(handler) = handler {
            handler(code, reason.to_string());
        }
    }
    pub fn message(&self, message: SocketMessage) {
        let handler = self.state.on_message.borrow().clone();
        if let Some(handler) = handler {
            handler(message);
        }
    }
    pub fn error(&self) {
        let handler = self.state.on_error.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
    pub fn set_on_error<F: Fn() + 'static>(&self, handler: Option<F>) {
        *self.state.on_error.borrow_mut() = handler.map(|f| Rc::new(f) as ErrorHandler);
    }
    pub fn on_error_handler(&self) -> Option<ErrorHandler> {
        self.state.on_error.borrow().clone()
    }
    pub fn replace_on_error(&self, handler: ErrorHandler) {
        *self.state.on_error.borrow_mut() = Some(handler);
    }
}

pub struct FakeDecoderShared {
    pub state: RefCell<String>,
    pub decode_queue_size: RefCell<usize>,
    pub configs: RefCell<Vec<VideoDecoderConfig>>,
    pub decoded: RefCell<Vec<EncodedChunk>>,
    output: RefCell<Option<Box<dyn FnMut(CanvasImage)>>>,
    error: RefCell<Option<Box<dyn FnMut()>>>,
}

struct FakeDecoderImpl {
    shared: Rc<FakeDecoderShared>,
}

impl VideoDecoderLike for FakeDecoderImpl {
    fn state(&self) -> String {
        self.shared.state.borrow().clone()
    }
    fn decode_queue_size(&self) -> usize {
        *self.shared.decode_queue_size.borrow()
    }
    fn configure(&mut self, config: &VideoDecoderConfig) -> Result<(), String> {
        self.shared.configs.borrow_mut().push(config.clone());
        *self.shared.state.borrow_mut() = "configured".to_string();
        Ok(())
    }
    fn decode(&mut self, chunk: EncodedChunk) -> Result<(), String> {
        self.shared.decoded.borrow_mut().push(chunk);
        Ok(())
    }
    fn close(&mut self) {
        *self.shared.state.borrow_mut() = "closed".to_string();
    }
}

#[derive(Clone)]
pub struct FakeDecoder {
    pub shared: Rc<FakeDecoderShared>,
}

impl FakeDecoder {
    pub fn state(&self) -> String {
        self.shared.state.borrow().clone()
    }
    pub fn configs(&self) -> Vec<VideoDecoderConfig> {
        self.shared.configs.borrow().clone()
    }
    pub fn decoded(&self) -> Vec<EncodedChunk> {
        self.shared.decoded.borrow().clone()
    }
    pub fn output(&self, frame: CanvasImage) {
        let mut output = self.shared.output.borrow_mut();
        if let Some(callback) = output.as_mut() {
            callback(frame);
        }
    }
    pub fn trigger_error(&self) {
        let mut error = self.shared.error.borrow_mut();
        if let Some(callback) = error.as_mut() {
            callback();
        }
    }
}

#[derive(Clone)]
pub struct FakeImage {
    pub state: Rc<FakeImageState>,
}

pub struct FakeImageState {
    pub natural_width: Cell<u32>,
    pub natural_height: Cell<u32>,
    pub src: RefCell<String>,
    listeners: RefCell<BTreeMap<u8, Vec<(u64, Rc<dyn Fn()>)>>>,
    next_listener: Cell<u64>,
}

impl FakeImage {
    pub fn new() -> Self {
        Self {
            state: Rc::new(FakeImageState {
                natural_width: Cell::new(0),
                natural_height: Cell::new(0),
                src: RefCell::new(String::new()),
                listeners: RefCell::new(BTreeMap::new()),
                next_listener: Cell::new(1),
            }),
        }
    }
    pub fn set_natural_size(&self, width: u32, height: u32) {
        self.state.natural_width.set(width);
        self.state.natural_height.set(height);
    }
    pub fn src(&self) -> String {
        self.state.src.borrow().clone()
    }
    pub fn emit(&self, event: MjpegImageEvent) {
        let key = event as u8;
        let listeners = self.state.listeners.borrow().get(&key).cloned().unwrap_or_default();
        for (_, listener) in listeners {
            listener();
        }
    }
}

impl MjpegImage for FakeImage {
    fn natural_width(&self) -> u32 {
        self.state.natural_width.get()
    }
    fn natural_height(&self) -> u32 {
        self.state.natural_height.get()
    }
    fn set_src(&self, src: &str) {
        *self.state.src.borrow_mut() = src.to_string();
    }
    fn remove_src(&self) {
        self.state.src.borrow_mut().clear();
    }
    fn add_listener(&self, event: MjpegImageEvent, listener: Rc<dyn Fn()>) {
        let id = self.state.next_listener.get();
        self.state.next_listener.set(id + 1);
        self.state.listeners.borrow_mut().entry(event as u8).or_default().push((id, listener));
    }
    fn remove_listener(&self, event: MjpegImageEvent, listener: Rc<dyn Fn()>) {
        if let Some(list) = self.state.listeners.borrow_mut().get_mut(&(event as u8)) {
            list.retain(|(_, existing)| !Rc::ptr_eq(existing, &listener));
        }
    }
}

pub struct RecordingSink {
    pub presented: Rc<RefCell<Vec<(u32, u32)>>>,
    pub result: Rc<Cell<bool>>,
}
impl DeviceFrameSink for RecordingSink {
    fn present(&self, _source: &CanvasImage, width: u32, height: u32) -> bool {
        self.presented.borrow_mut().push((width, height));
        self.result.get()
    }
}

pub struct LogEvents {
    pub log: Rc<RefCell<Vec<String>>>,
}
fn num(value: f64) -> String {
    if value.fract() == 0.0 { format!("{}", value as i64) } else { format!("{value}") }
}
fn orientation_str(orientation: aiden_devices::shared::DeviceOrientationValue) -> &'static str {
    match orientation {
        aiden_devices::shared::DeviceOrientationValue::Portrait => "portrait",
        aiden_devices::shared::DeviceOrientationValue::LandscapeLeft => "landscape_left",
        aiden_devices::shared::DeviceOrientationValue::PortraitUpsideDown => "portrait_upside_down",
        aiden_devices::shared::DeviceOrientationValue::LandscapeRight => "landscape_right",
    }
}
impl DeviceStreamEvents for LogEvents {
    fn on_status(&self, status: aiden_devices::client::DeviceStreamStatus, detail: Option<&str>) {
        self.log.borrow_mut().push(match detail {
            Some(detail) => format!("status:{}:{detail}", status.as_str()),
            None => format!("status:{}", status.as_str()),
        });
    }
    fn on_screen(&self, screen: DeviceScreen) {
        self.log.borrow_mut().push(format!(
            "screen:{}x{}:{}",
            num(screen.width),
            num(screen.height),
            orientation_str(screen.orientation)
        ));
    }
    fn on_unauthorized(&self) {
        self.log.borrow_mut().push("unauthorized".to_string());
    }
    fn on_mjpeg_fallback(&self, url: &str) {
        self.log.borrow_mut().push(format!("mjpeg:{url}"));
    }
    fn on_input_connected(&self, connected: bool, _detail: Option<&str>) {
        self.log.borrow_mut().push(format!("input:{connected}"));
    }
    fn on_duo_control(&self, state: &aiden_devices::client::DuoControlState) {
        self.log.borrow_mut().push(format!("duo:{}:{}", state.pending, state.error.as_deref().unwrap_or("")));
    }
}

pub type FetchCallback = Box<dyn FnOnce(Result<StreamResponse, String>)>;
pub type FetchHandler = Box<dyn FnMut(String, AbortSignal, FetchCallback)>;
#[derive(Default)]
pub struct Handlers {
    pub mjpeg: Option<FetchHandler>,
    pub avcc: Option<FetchHandler>,
}

pub struct TestRuntime {
    clock: FakeClock,
    sockets: Rc<RefCell<Vec<FakeSocket>>>,
    fetches: Rc<RefCell<Vec<String>>>,
    handlers: Rc<RefCell<Handlers>>,
    decoders: Rc<RefCell<Vec<FakeDecoder>>>,
    supported: Rc<Cell<bool>>,
    has_webcodecs: bool,
    has_bitmap: bool,
    bitmap_callbacks: Rc<RefCell<Vec<Box<dyn FnOnce(Result<CanvasImage, String>)>>>>,
    socket_factory: Rc<RefCell<Option<Rc<dyn Fn(String) -> SocketHandle>>>>,
}

impl StreamRuntime for TestRuntime {
    fn fetch(&mut self, url: &str, signal: AbortSignal, callback: FetchCallback) {
        self.fetches.borrow_mut().push(url.to_string());
        let mut handlers = self.handlers.borrow_mut();
        let handler = if url.contains("stream.avcc") { handlers.avcc.as_mut() } else { handlers.mjpeg.as_mut() };
        if let Some(handler) = handler {
            handler(url.to_string(), signal, callback);
        } else {
            callback(Err("no fetch handler".to_string()));
        }
    }
    fn create_socket(&mut self, url: &str) -> SocketHandle {
        let custom = self.socket_factory.borrow().clone();
        if let Some(factory) = custom {
            return factory(url.to_string());
        }
        let (socket, handle) = FakeSocket::new(url);
        self.sockets.borrow_mut().push(socket);
        handle
    }
    fn has_webcodecs(&self) -> bool {
        self.has_webcodecs
    }
    fn has_image_bitmap(&self) -> bool {
        self.has_bitmap
    }
    fn is_config_supported(&mut self, _config: &VideoDecoderConfig, callback: Box<dyn FnOnce(bool)>) {
        callback(self.supported.get());
    }
    fn create_video_decoder(&mut self, output: Box<dyn FnMut(CanvasImage)>, error: Box<dyn FnMut()>) -> DecoderRef {
        let shared = Rc::new(FakeDecoderShared {
            state: RefCell::new("unconfigured".to_string()),
            decode_queue_size: RefCell::new(0),
            configs: RefCell::new(Vec::new()),
            decoded: RefCell::new(Vec::new()),
            output: RefCell::new(Some(output)),
            error: RefCell::new(Some(error)),
        });
        self.decoders.borrow_mut().push(FakeDecoder { shared: shared.clone() });
        Rc::new(RefCell::new(FakeDecoderImpl { shared }))
    }
    fn create_chunk(&mut self, kind: EncodedChunkType, timestamp: u64, data: Vec<u8>) -> EncodedChunk {
        EncodedChunk { kind, timestamp, data }
    }
    fn create_image_bitmap(&mut self, _bytes: Vec<u8>, callback: Box<dyn FnOnce(Result<CanvasImage, String>)>) {
        self.bitmap_callbacks.borrow_mut().push(callback);
    }
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        self.clock.set_timeout(callback, ms as f64)
    }
    fn clear_timeout(&mut self, timer: u64) {
        self.clock.clear_timeout(timer);
    }
    fn now_ms(&self) -> i64 {
        self.clock.now() as i64
    }
}

pub struct Harness {
    pub clock: FakeClock,
    pub sockets: Rc<RefCell<Vec<FakeSocket>>>,
    pub fetches: Rc<RefCell<Vec<String>>>,
    pub log: Rc<RefCell<Vec<String>>>,
    pub presented: Rc<RefCell<Vec<(u32, u32)>>>,
    pub handlers: Rc<RefCell<Handlers>>,
    pub decoders: Rc<RefCell<Vec<FakeDecoder>>>,
    pub supported: Rc<Cell<bool>>,
    pub present_result: Rc<Cell<bool>>,
    pub runtime: Rc<RefCell<dyn StreamRuntime>>,
    pub sink: Rc<RecordingSink>,
    pub events: Rc<LogEvents>,
    pub bitmap_callbacks: Rc<RefCell<Vec<Box<dyn FnOnce(Result<CanvasImage, String>)>>>>,
    pub socket_factory: Rc<RefCell<Option<Rc<dyn Fn(String) -> SocketHandle>>>>,
}

pub struct HarnessOptions {
    pub webcodecs: bool,
    pub prefer_mjpeg: bool,
    pub android: bool,
    pub expires_at: i64,
    pub has_bitmap: bool,
    pub with_runtime_now: bool,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            webcodecs: false,
            prefer_mjpeg: false,
            android: false,
            expires_at: 60_000,
            has_bitmap: true,
            with_runtime_now: true,
        }
    }
}

impl Harness {
    pub fn new(options: HarnessOptions) -> Self {
        let clock = FakeClock::new();
        let sockets = Rc::new(RefCell::new(Vec::new()));
        let fetches = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::new(RefCell::new(Vec::new()));
        let presented = Rc::new(RefCell::new(Vec::new()));
        let decoders = Rc::new(RefCell::new(Vec::new()));
        let supported = Rc::new(Cell::new(true));
        let bitmap_callbacks = Rc::new(RefCell::new(Vec::new()));
        let handlers = Rc::new(RefCell::new(Handlers {
            mjpeg: Some(Box::new(|_url, _signal, callback| {
                callback(Ok(StreamResponse { status: 200, body: Some(Box::new(FakeStreamBody::from_bytes(vec![1]))) }));
            })),
            avcc: Some(Box::new(|_url, _signal, callback| {
                callback(Ok(StreamResponse { status: 503, body: None }));
            })),
        }));
        let socket_factory: Rc<RefCell<Option<Rc<dyn Fn(String) -> SocketHandle>>>> = Rc::new(RefCell::new(None));
        let runtime = Rc::new(RefCell::new(TestRuntime {
            clock: clock.clone(),
            sockets: sockets.clone(),
            fetches: fetches.clone(),
            handlers: handlers.clone(),
            decoders: decoders.clone(),
            supported: supported.clone(),
            has_webcodecs: options.webcodecs,
            has_bitmap: options.has_bitmap,
            bitmap_callbacks: bitmap_callbacks.clone(),
            socket_factory: socket_factory.clone(),
        }));
        let runtime: Rc<RefCell<dyn StreamRuntime>> = runtime;
        let sink = Rc::new(RecordingSink { presented: presented.clone(), result: Rc::new(Cell::new(true)) });
        let events = Rc::new(LogEvents { log: log.clone() });
        Self {
            clock,
            sockets,
            fetches,
            log,
            presented,
            handlers,
            decoders,
            supported,
            present_result: sink.result.clone(),
            runtime,
            sink,
            events,
            bitmap_callbacks,
            socket_factory,
        }
    }
}

pub fn envelope(tag: u8, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len() + 1).expect("length");
    let mut out = Vec::with_capacity(5 + payload.len());
    out.extend_from_slice(&length.to_be_bytes());
    out.push(tag);
    out.extend_from_slice(payload);
    out
}

pub fn semu(annex_b: &[u8], key: bool, pts: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + annex_b.len());
    out.extend_from_slice(b"SEMU");
    out.push(1);
    out.push(u8::from(key));
    out.push(0);
    out.push(0);
    out.extend_from_slice(&pts.to_be_bytes());
    out.extend_from_slice(annex_b);
    out
}
