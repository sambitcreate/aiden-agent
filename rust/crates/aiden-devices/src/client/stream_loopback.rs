//! Loopback [`StreamRuntime`] production adapter for the device stream client.
//!
//! HTTP stream opens and WebSocket handshakes/reads run on worker threads using the crate's
//! loopback transports ([`StreamHttpConnection`] and RFC 6455 framing). Because the client and its
//! callbacks live on the UI thread, results are queued as `Send` events and delivered when the
//! owner's [`LoopbackRuntimeHandle::pump`] runs; timers are fired by the same pump.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::client::stream_runtime::{
    AbortSignal, BodyReadCallback, CanvasImage, DecoderRef, EncodedChunk, EncodedChunkType, SocketMessage, SocketSend,
    StreamResponse, StreamRuntime, StreamSocket, VideoDecoderConfig, VideoDecoderLike,
};
use crate::device_stream::StreamHttpConnection;

type FetchCallback = Box<dyn FnOnce(Result<StreamResponse, String>)>;
type FulfilledRead = (BodyReadCallback, Result<Option<Vec<u8>>, String>);
type TimerEntry = (Instant, Box<dyn FnOnce()>);

const LOOPBACK_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_READ_TIMEOUT: Duration = Duration::from_millis(100);
const WS_MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
/// How much of one body may wait unread before its reader stops taking bytes from the connection,
/// as a browser's stream does. Without it a window that stops pumping would buffer video forever.
const BODY_MAX_QUEUED_BYTES: usize = 8 * 1024 * 1024;
const BODY_ROOM_POLL: Duration = Duration::from_millis(100);

/// The bytes of one body that were received but not read yet.
#[derive(Default)]
struct BodyFlow {
    queued: Mutex<usize>,
    room: Condvar,
}

impl BodyFlow {
    fn add(&self, bytes: usize) {
        *self.queued.lock().unwrap_or_else(PoisonError::into_inner) += bytes;
    }
    fn take(&self, bytes: usize) {
        let mut queued = self.queued.lock().unwrap_or_else(PoisonError::into_inner);
        *queued = queued.saturating_sub(bytes);
        self.room.notify_all();
    }
    /// Waits until the owner has read enough, or the body is cancelled.
    fn wait_for_room(&self, cancel: &AtomicBool) {
        let mut queued = self.queued.lock().unwrap_or_else(PoisonError::into_inner);
        while *queued >= BODY_MAX_QUEUED_BYTES && !cancel.load(Ordering::SeqCst) {
            queued = self.room.wait_timeout(queued, BODY_ROOM_POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

enum RuntimeEvent {
    FetchOpened { fetch_id: u64, body_id: u64, status: u16 },
    FetchFailed { fetch_id: u64, body_id: u64, error: String },
    BodyChunk { body_id: u64, bytes: Vec<u8> },
    BodyEnd { body_id: u64 },
    BodyError { body_id: u64, error: String },
    SocketOpen { socket_id: u64 },
    SocketMessage { socket_id: u64, message: SocketMessage },
    SocketClosed { socket_id: u64, code: u16, reason: String },
    SocketError { socket_id: u64 },
}

#[derive(Default)]
struct RuntimeCore {
    events: Mutex<VecDeque<RuntimeEvent>>,
}

impl RuntimeCore {
    fn push(&self, event: RuntimeEvent) {
        self.events.lock().unwrap_or_else(PoisonError::into_inner).push_back(event);
    }
}

struct BodyState {
    chunks: VecDeque<Vec<u8>>,
    pending: Option<BodyReadCallback>,
    eof: bool,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
    flow: Arc<BodyFlow>,
}

impl BodyState {
    fn next_chunk(&mut self) -> Option<Vec<u8>> {
        let chunk = self.chunks.pop_front()?;
        self.flow.take(chunk.len());
        Some(chunk)
    }

    fn fulfill(&mut self) -> Option<FulfilledRead> {
        let callback = self.pending.take()?;
        if let Some(error) = self.error.take() {
            return Some((callback, Err(error)));
        }
        if let Some(chunk) = self.next_chunk() {
            return Some((callback, Ok(Some(chunk))));
        }
        if self.eof {
            return Some((callback, Ok(None)));
        }
        self.pending = Some(callback);
        None
    }
}

struct LoopbackStreamBody {
    id: u64,
    state: Rc<RefCell<BodyState>>,
    owner: Weak<RuntimeState>,
}

impl LoopbackStreamBody {
    fn cancel_impl(&mut self, callback: Box<dyn FnOnce()>) {
        let pending = {
            let mut state = self.state.borrow_mut();
            state.cancel.store(true, Ordering::SeqCst);
            state.chunks.clear();
            state.eof = true;
            state.pending.take()
        };
        if let Some(pending) = pending {
            pending(Err("Aborted".to_string()));
        }
        if let Some(owner) = self.owner.upgrade() {
            owner.remove_body(self.id);
        }
        callback();
    }
}

impl Drop for LoopbackStreamBody {
    fn drop(&mut self) {
        self.state.borrow().cancel.store(true, Ordering::SeqCst);
        if let Some(owner) = self.owner.upgrade() {
            owner.remove_body(self.id);
        }
    }
}

impl crate::client::stream_runtime::StreamBody for LoopbackStreamBody {
    fn read(&mut self, callback: BodyReadCallback) {
        let immediate = {
            let mut state = self.state.borrow_mut();
            if let Some(error) = state.error.take() {
                Some(Err(error))
            } else if let Some(chunk) = state.next_chunk() {
                Some(Ok(Some(chunk)))
            } else if state.eof {
                Some(Ok(None))
            } else {
                state.pending = Some(callback);
                return;
            }
        };
        if let Some(result) = immediate {
            callback(result);
        }
    }

    fn cancel(&mut self, callback: Box<dyn FnOnce()>) {
        self.cancel_impl(callback);
    }
}

struct SocketShared {
    id: u64,
    ready_state: i32,
    cancelled: bool,
    /// The close event was delivered; it arrives once, also after the client's own `close()`.
    close_reported: bool,
    on_open: Option<crate::client::stream_runtime::OpenHandler>,
    on_message: Option<crate::client::stream_runtime::MessageHandler>,
    on_close: Option<crate::client::stream_runtime::CloseHandler>,
    on_error: Option<crate::client::stream_runtime::ErrorHandler>,
    cancel: Arc<AtomicBool>,
    writer: Arc<Mutex<Option<TcpStream>>>,
}

struct LoopbackSocket {
    shared: Rc<RefCell<SocketShared>>,
    core: Arc<RuntimeCore>,
}

/// A socket nobody holds ends its connection, as a browser does for a page that is gone.
impl Drop for LoopbackSocket {
    fn drop(&mut self) {
        let shared = self.shared.borrow();
        shared.cancel.store(true, Ordering::SeqCst);
        hang_up(&shared.writer);
    }
}

/// Ends the connection and gives back this side's descriptor. The worker holds a clone, whose read
/// returns at once; it closes that one as it ends.
fn hang_up(writer: &Mutex<Option<TcpStream>>) {
    let stream = writer.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(stream) = stream {
        let _ignored = stream.shutdown(Shutdown::Both);
    }
}

impl StreamSocket for LoopbackSocket {
    fn ready_state(&self) -> i32 {
        self.shared.borrow().ready_state
    }

    fn set_binary_type_arraybuffer(&mut self) {}

    fn send(&mut self, data: SocketSend) {
        let (opcode, bytes) = match data {
            SocketSend::Binary(bytes) => (0x2, bytes),
            SocketSend::Text(text) => (0x1, text.into_bytes()),
        };
        let (id, writer) = {
            let shared = self.shared.borrow();
            if shared.cancelled {
                return;
            }
            (shared.id, shared.writer.clone())
        };
        if send_masked_frame(&writer, opcode, &bytes).is_err() {
            self.core.push(RuntimeEvent::SocketError { socket_id: id });
        }
    }

    fn close(&mut self) {
        let (id, writer) = {
            let mut shared = self.shared.borrow_mut();
            if shared.cancelled {
                return;
            }
            shared.cancelled = true;
            shared.cancel.store(true, Ordering::SeqCst);
            shared.ready_state = 3;
            (shared.id, shared.writer.clone())
        };
        // A browser socket reports its close even when the page closed it. The client relies on that
        // to reconnect after an error on an open socket.
        self.core.push(RuntimeEvent::SocketClosed { socket_id: id, code: 1006, reason: String::new() });
        hang_up(&writer);
    }

    fn set_on_open(&mut self, handler: Option<crate::client::stream_runtime::OpenHandler>) {
        self.shared.borrow_mut().on_open = handler;
    }

    fn set_on_message(&mut self, handler: Option<crate::client::stream_runtime::MessageHandler>) {
        self.shared.borrow_mut().on_message = handler;
    }

    fn set_on_close(&mut self, handler: Option<crate::client::stream_runtime::CloseHandler>) {
        self.shared.borrow_mut().on_close = handler;
    }

    fn set_on_error(&mut self, handler: Option<crate::client::stream_runtime::ErrorHandler>) {
        self.shared.borrow_mut().on_error = handler;
    }
}

#[derive(Default)]
struct RuntimeInner {
    next_id: u64,
    timers: BTreeMap<u64, TimerEntry>,
    fetches: HashMap<u64, FetchCallback>,
    bodies: HashMap<u64, Rc<RefCell<BodyState>>>,
    sockets: HashMap<u64, Weak<RefCell<SocketShared>>>,
}

struct RuntimeState {
    core: Arc<RuntimeCore>,
    inner: RefCell<RuntimeInner>,
    self_weak: Weak<RuntimeState>,
}

impl RuntimeState {
    fn new() -> Rc<Self> {
        Rc::new_cyclic(|weak| Self {
            core: Arc::new(RuntimeCore::default()),
            inner: RefCell::new(RuntimeInner::default()),
            self_weak: weak.clone(),
        })
    }

    fn next_id(&self) -> u64 {
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_id;
        inner.next_id += 1;
        id
    }

    fn remove_body(&self, id: u64) {
        self.inner.borrow_mut().bodies.remove(&id);
    }

    fn fetch(&self, url: &str, signal: AbortSignal, callback: FetchCallback) {
        let fetch_id = self.next_id();
        let body_id = self.next_id();
        let cancel = Arc::new(AtomicBool::new(false));
        let flow = Arc::new(BodyFlow::default());
        let body_state = Rc::new(RefCell::new(BodyState {
            chunks: VecDeque::new(),
            pending: None,
            eof: false,
            error: None,
            cancel: cancel.clone(),
            flow: flow.clone(),
        }));
        {
            let mut inner = self.inner.borrow_mut();
            inner.fetches.insert(fetch_id, callback);
            inner.bodies.insert(body_id, body_state);
        }
        let cancel_for_signal = cancel.clone();
        let core_for_signal = self.core.clone();
        signal.on_abort(move || {
            cancel_for_signal.store(true, Ordering::SeqCst);
            // Reject at once: the worker may be waiting for a server that never answers.
            core_for_signal.push(RuntimeEvent::FetchFailed { fetch_id, body_id, error: "Aborted".to_string() });
            core_for_signal.push(RuntimeEvent::BodyError { body_id, error: "Aborted".to_string() });
        });
        let core = self.core.clone();
        let url = url.to_string();
        let spawned = std::thread::Builder::new()
            .name("loopback-stream-fetch".to_string())
            .spawn(move || run_fetch_worker(core, fetch_id, body_id, url, cancel, flow));
        if let Err(error) = spawned {
            self.core.push(RuntimeEvent::FetchFailed { fetch_id, body_id, error: error.to_string() });
        }
    }

    fn set_timeout(&self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        let id = self.next_id();
        let now = monotonic_now();
        let deadline = now.checked_add(Duration::from_millis(ms)).unwrap_or(now);
        self.inner.borrow_mut().timers.insert(id, (deadline, callback));
        id
    }

    fn clear_timeout(&self, timer: u64) {
        self.inner.borrow_mut().timers.remove(&timer);
    }

    fn create_socket(&self, url: &str) -> Rc<RefCell<dyn StreamSocket>> {
        let id = self.next_id();
        let cancel = Arc::new(AtomicBool::new(false));
        let writer = Arc::new(Mutex::new(None));
        let shared = Rc::new(RefCell::new(SocketShared {
            id,
            ready_state: 0,
            cancelled: false,
            close_reported: false,
            on_open: None,
            on_message: None,
            on_close: None,
            on_error: None,
            cancel: cancel.clone(),
            writer: writer.clone(),
        }));
        self.inner.borrow_mut().sockets.insert(id, Rc::downgrade(&shared));
        let core = self.core.clone();
        let url = url.to_string();
        let spawned = std::thread::Builder::new().name("loopback-stream-socket".to_string()).spawn(move || {
            run_socket_worker(&core, id, &url, &cancel, &writer);
            hang_up(&writer);
        });
        if let Err(_error) = spawned {
            self.core.push(RuntimeEvent::SocketError { socket_id: id });
        }
        Rc::new(RefCell::new(LoopbackSocket { shared, core: self.core.clone() }))
    }

    fn socket_shared(&self, id: u64) -> Option<Rc<RefCell<SocketShared>>> {
        let weak = {
            let inner = self.inner.borrow();
            inner.sockets.get(&id).cloned()
        };
        weak.as_ref().and_then(Weak::upgrade)
    }

    fn update_body(&self, id: u64, update: BodyUpdate) {
        let body = {
            let inner = self.inner.borrow();
            inner.bodies.get(&id).cloned()
        };
        let Some(body) = body else { return };
        let fulfilled = {
            let mut state = body.borrow_mut();
            match update {
                BodyUpdate::Chunk(bytes) => state.chunks.push_back(bytes),
                BodyUpdate::End => state.eof = true,
                BodyUpdate::Error(error) => state.error = Some(error),
            }
            state.fulfill()
        };
        if let Some((callback, result)) = fulfilled {
            callback(result);
        }
    }

    fn dispatch(&self, event: RuntimeEvent) {
        match event {
            RuntimeEvent::FetchOpened { fetch_id, body_id, status } => {
                let callback = self.inner.borrow_mut().fetches.remove(&fetch_id);
                let body = {
                    let inner = self.inner.borrow();
                    inner.bodies.get(&body_id).cloned()
                };
                let Some(callback) = callback else {
                    if let (Some(weak), Some(body)) = (self.self_weak.upgrade(), body) {
                        weak.remove_body(body_id);
                        body.borrow().cancel.store(true, Ordering::SeqCst);
                    }
                    return;
                };
                match body {
                    Some(state) => {
                        let stream_body = LoopbackStreamBody { id: body_id, state, owner: self.self_weak.clone() };
                        callback(Ok(StreamResponse { status, body: Some(Box::new(stream_body)) }));
                    }
                    None => callback(Err("Stream body is unavailable".to_string())),
                }
            }
            RuntimeEvent::FetchFailed { fetch_id, body_id, error } => {
                let callback = self.inner.borrow_mut().fetches.remove(&fetch_id);
                if let Some(callback) = callback {
                    self.remove_body(body_id);
                    callback(Err(error));
                }
            }
            RuntimeEvent::BodyChunk { body_id, bytes } => self.update_body(body_id, BodyUpdate::Chunk(bytes)),
            RuntimeEvent::BodyEnd { body_id } => self.update_body(body_id, BodyUpdate::End),
            RuntimeEvent::BodyError { body_id, error } => self.update_body(body_id, BodyUpdate::Error(error)),
            RuntimeEvent::SocketOpen { socket_id } => {
                let Some(shared) = self.socket_shared(socket_id) else { return };
                let handler = {
                    let mut shared = shared.borrow_mut();
                    if shared.cancelled {
                        return;
                    }
                    shared.ready_state = 1;
                    shared.on_open.clone()
                };
                if let Some(handler) = handler {
                    handler();
                }
            }
            RuntimeEvent::SocketMessage { socket_id, message } => {
                let Some(shared) = self.socket_shared(socket_id) else { return };
                let handler = {
                    let shared = shared.borrow();
                    if shared.cancelled {
                        return;
                    }
                    shared.on_message.clone()
                };
                if let Some(handler) = handler {
                    handler(message);
                }
            }
            RuntimeEvent::SocketClosed { socket_id, code, reason } => {
                let shared = self.socket_shared(socket_id);
                self.inner.borrow_mut().sockets.remove(&socket_id);
                let Some(shared) = shared else { return };
                // A closed socket calls nothing again, so it lets go of what its handlers hold: once
                // unborrowed, because dropping one may drop the socket itself.
                let (handler, _retired) = {
                    let mut shared = shared.borrow_mut();
                    if std::mem::replace(&mut shared.close_reported, true) {
                        return;
                    }
                    shared.ready_state = 3;
                    let retired = (shared.on_open.take(), shared.on_message.take(), shared.on_error.take());
                    (shared.on_close.take(), retired)
                };
                if let Some(handler) = handler {
                    handler(code, reason);
                }
            }
            RuntimeEvent::SocketError { socket_id } => {
                let Some(shared) = self.socket_shared(socket_id) else { return };
                let handler = {
                    let mut shared = shared.borrow_mut();
                    if shared.cancelled {
                        return;
                    }
                    shared.ready_state = 3;
                    shared.on_error.clone()
                };
                if let Some(handler) = handler {
                    handler();
                }
            }
        }
    }

    fn pump(&self) {
        loop {
            let mut worked = false;
            loop {
                let event = {
                    let mut events = self.core.events.lock().unwrap_or_else(PoisonError::into_inner);
                    events.pop_front()
                };
                let Some(event) = event else { break };
                self.dispatch(event);
                worked = true;
            }
            let now = monotonic_now();
            let due = {
                let inner = self.inner.borrow();
                inner
                    .timers
                    .iter()
                    .filter(|(_, (deadline, _))| *deadline <= now)
                    .min_by(|(left_id, (left, _)), (right_id, (right, _))| left.cmp(right).then(left_id.cmp(right_id)))
                    .map(|(id, _)| *id)
            };
            if let Some(id) = due {
                let callback = self.inner.borrow_mut().timers.remove(&id).map(|(_, callback)| callback);
                if let Some(callback) = callback {
                    callback();
                    worked = true;
                }
            }
            if !worked {
                break;
            }
        }
    }
}

enum BodyUpdate {
    Chunk(Vec<u8>),
    End,
    Error(String),
}

/// The loopback stream runtime. Drive its queued callbacks and timers from the owner thread by
/// calling [`LoopbackRuntimeHandle::pump`].
pub struct LoopbackStreamRuntime {
    state: Rc<RuntimeState>,
}

impl LoopbackStreamRuntime {
    pub fn new() -> Self {
        Self { state: RuntimeState::new() }
    }

    /// A cloneable pump handle for the runtime's owner thread.
    pub fn handle(&self) -> LoopbackRuntimeHandle {
        LoopbackRuntimeHandle { state: self.state.clone() }
    }
}

impl Default for LoopbackStreamRuntime {
    fn default() -> Self {
        Self::new()
    }
}

/// Owner-thread driver for [`LoopbackStreamRuntime`]. Running [`Self::pump`] delivers queued
/// network events and fires due timers.
#[derive(Clone)]
pub struct LoopbackRuntimeHandle {
    state: Rc<RuntimeState>,
}

impl LoopbackRuntimeHandle {
    pub fn pump(&self) {
        self.state.pump();
    }
}

struct UnsupportedVideoDecoder;

impl VideoDecoderLike for UnsupportedVideoDecoder {
    fn state(&self) -> String {
        "unconfigured".to_string()
    }

    fn decode_queue_size(&self) -> usize {
        0
    }

    fn configure(&mut self, _config: &VideoDecoderConfig) -> Result<(), String> {
        Err("Video decoding is unavailable in the loopback runtime".to_string())
    }

    fn decode(&mut self, _chunk: EncodedChunk) -> Result<(), String> {
        Err("Video decoding is unavailable in the loopback runtime".to_string())
    }

    fn close(&mut self) {}
}

impl StreamRuntime for LoopbackStreamRuntime {
    fn fetch(&mut self, url: &str, signal: AbortSignal, callback: FetchCallback) {
        self.state.fetch(url, signal, callback);
    }

    fn create_socket(&mut self, url: &str) -> Rc<RefCell<dyn StreamSocket>> {
        self.state.create_socket(url)
    }

    fn has_webcodecs(&self) -> bool {
        false
    }

    fn has_image_bitmap(&self) -> bool {
        false
    }

    fn is_config_supported(&mut self, _config: &VideoDecoderConfig, callback: Box<dyn FnOnce(bool)>) {
        callback(false);
    }

    fn create_video_decoder(&mut self, _output: Box<dyn FnMut(CanvasImage)>, _error: Box<dyn FnMut()>) -> DecoderRef {
        Rc::new(RefCell::new(UnsupportedVideoDecoder))
    }

    fn create_chunk(&mut self, kind: EncodedChunkType, timestamp: u64, data: Vec<u8>) -> EncodedChunk {
        EncodedChunk { kind, timestamp, data }
    }

    fn create_image_bitmap(&mut self, _bytes: Vec<u8>, callback: Box<dyn FnOnce(Result<CanvasImage, String>)>) {
        callback(Err("Image decoding is unavailable in the loopback runtime".to_string()));
    }

    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        self.state.set_timeout(callback, ms)
    }

    fn clear_timeout(&mut self, timer: u64) {
        self.state.clear_timeout(timer);
    }

    fn now_ms(&self) -> i64 {
        epoch_now_ms()
    }
}

#[expect(clippy::disallowed_methods, reason = "real monotonic time for loopback socket and timer deadlines")]
fn monotonic_now() -> Instant {
    Instant::now()
}

#[expect(clippy::disallowed_methods, reason = "wall-clock grant expiry timestamps for loopback stream connections")]
fn epoch_now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_millis() as i64).unwrap_or(0)
}

fn run_fetch_worker(
    core: Arc<RuntimeCore>,
    fetch_id: u64,
    body_id: u64,
    url: String,
    cancel: Arc<AtomicBool>,
    flow: Arc<BodyFlow>,
) {
    if cancel.load(Ordering::SeqCst) {
        core.push(RuntimeEvent::FetchFailed { fetch_id, body_id, error: "Aborted".to_string() });
        return;
    }
    let mut connection = match StreamHttpConnection::open(&url, LOOPBACK_CONNECT_TIMEOUT) {
        Ok(connection) => connection,
        Err(error) => {
            core.push(RuntimeEvent::FetchFailed { fetch_id, body_id, error });
            return;
        }
    };
    if cancel.load(Ordering::SeqCst) {
        connection.close();
        core.push(RuntimeEvent::FetchFailed { fetch_id, body_id, error: "Aborted".to_string() });
        return;
    }
    core.push(RuntimeEvent::FetchOpened { fetch_id, body_id, status: connection.status });
    let mut buffer = [0u8; 8192];
    loop {
        flow.wait_for_room(&cancel);
        if cancel.load(Ordering::SeqCst) {
            connection.close();
            return;
        }
        match connection.read_body(&mut buffer) {
            Ok(Some(0)) => continue,
            Ok(Some(read)) => {
                flow.add(read);
                core.push(RuntimeEvent::BodyChunk { body_id, bytes: buffer[..read].to_vec() });
            }
            Ok(None) => {
                core.push(RuntimeEvent::BodyEnd { body_id });
                return;
            }
            Err(error) => {
                if cancel.load(Ordering::SeqCst) {
                    connection.close();
                    return;
                }
                core.push(RuntimeEvent::BodyError { body_id, error });
                return;
            }
        }
    }
}

struct WsFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

fn run_socket_worker(
    core: &RuntimeCore,
    socket_id: u64,
    url: &str,
    cancel: &AtomicBool,
    writer: &Mutex<Option<TcpStream>>,
) {
    if cancel.load(Ordering::SeqCst) {
        return;
    }
    let (mut stream, leftover) = match connect_websocket(url, cancel, writer) {
        Ok(connection) => connection,
        Err(_error) => {
            if !cancel.load(Ordering::SeqCst) {
                core.push(RuntimeEvent::SocketError { socket_id });
            }
            return;
        }
    };
    if cancel.load(Ordering::SeqCst) {
        return;
    }
    core.push(RuntimeEvent::SocketOpen { socket_id });
    let mut read_buffer = leftover;
    let mut fragment_opcode: Option<u8> = None;
    let mut message_buffer = Vec::new();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        match parse_frame(&mut read_buffer) {
            Ok(Some(frame)) => match frame.opcode {
                0x0 => {
                    let Some(opcode) = fragment_opcode else {
                        core.push(RuntimeEvent::SocketClosed {
                            socket_id,
                            code: 1002,
                            reason: "unexpected continuation frame".to_string(),
                        });
                        return;
                    };
                    if message_buffer.len() + frame.payload.len() > WS_MAX_MESSAGE_BYTES {
                        core.push(RuntimeEvent::SocketClosed {
                            socket_id,
                            code: 1009,
                            reason: "message too big".to_string(),
                        });
                        return;
                    }
                    message_buffer.extend_from_slice(&frame.payload);
                    if frame.fin {
                        fragment_opcode = None;
                        let full = std::mem::take(&mut message_buffer);
                        let message = if opcode == 0x1 {
                            SocketMessage::Text(String::from_utf8_lossy(&full).to_string())
                        } else {
                            SocketMessage::Binary(full)
                        };
                        core.push(RuntimeEvent::SocketMessage { socket_id, message });
                    }
                }
                0x1 | 0x2 => {
                    if fragment_opcode.is_some() {
                        core.push(RuntimeEvent::SocketClosed {
                            socket_id,
                            code: 1002,
                            reason: "nested fragmented message".to_string(),
                        });
                        return;
                    }
                    if frame.fin {
                        let message = if frame.opcode == 0x1 {
                            SocketMessage::Text(String::from_utf8_lossy(&frame.payload).to_string())
                        } else {
                            SocketMessage::Binary(frame.payload)
                        };
                        core.push(RuntimeEvent::SocketMessage { socket_id, message });
                    } else {
                        fragment_opcode = Some(frame.opcode);
                        message_buffer = frame.payload;
                    }
                }
                0x8 => {
                    let code = if frame.payload.len() >= 2 {
                        u16::from_be_bytes([frame.payload[0], frame.payload[1]])
                    } else {
                        1005
                    };
                    let reason = if frame.payload.len() > 2 {
                        String::from_utf8_lossy(&frame.payload[2..]).to_string()
                    } else {
                        String::new()
                    };
                    let _ignored = send_masked_frame(writer, 0x8, &[]);
                    core.push(RuntimeEvent::SocketClosed { socket_id, code, reason });
                    return;
                }
                0x9 => {
                    let _ignored = send_masked_frame(writer, 0xa, &frame.payload);
                }
                0xa => {}
                _ => {
                    core.push(RuntimeEvent::SocketClosed {
                        socket_id,
                        code: 1002,
                        reason: "unsupported websocket opcode".to_string(),
                    });
                    return;
                }
            },
            Ok(None) => {
                let mut buffer = [0u8; 4096];
                match stream.read(&mut buffer) {
                    Ok(0) => {
                        if !cancel.load(Ordering::SeqCst) {
                            core.push(RuntimeEvent::SocketClosed { socket_id, code: 1006, reason: String::new() });
                        }
                        return;
                    }
                    Ok(read) => read_buffer.extend_from_slice(&buffer[..read]),
                    Err(error) if is_idle(&error) => continue,
                    Err(_) => {
                        if !cancel.load(Ordering::SeqCst) {
                            core.push(RuntimeEvent::SocketClosed { socket_id, code: 1006, reason: String::new() });
                        }
                        return;
                    }
                }
            }
            Err(reason) => {
                if !cancel.load(Ordering::SeqCst) {
                    core.push(RuntimeEvent::SocketClosed { socket_id, code: 1002, reason });
                }
                return;
            }
        }
    }
}

fn connect_websocket(
    url: &str,
    cancel: &AtomicBool,
    writer: &Mutex<Option<TcpStream>>,
) -> Result<(TcpStream, Vec<u8>), String> {
    let rest = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| "input socket URL must be ws".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let address = authority
        .parse::<SocketAddr>()
        .or_else(|_| {
            authority
                .to_socket_addrs()
                .ok()
                .and_then(|mut addresses| addresses.next())
                .ok_or_else(|| "invalid input socket host".to_string())
        })
        .map_err(|error| error.to_string())?;
    if cancel.load(Ordering::SeqCst) {
        return Err("Aborted".to_string());
    }
    let mut stream =
        TcpStream::connect_timeout(&address, LOOPBACK_CONNECT_TIMEOUT).map_err(|error| error.to_string())?;
    let _ignored = stream.set_read_timeout(Some(HANDSHAKE_READ_TIMEOUT));
    let _ignored = stream.set_write_timeout(Some(LOOPBACK_CONNECT_TIMEOUT));
    if let Ok(clone) = stream.try_clone() {
        *writer.lock().unwrap_or_else(PoisonError::into_inner) = Some(clone);
    }
    let key = STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).map_err(|error| error.to_string())?;
    let _ignored = stream.flush();
    let mut raw = Vec::new();
    let mut buffer = [0u8; 4096];
    let split = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Aborted".to_string());
        }
        if let Some(position) = find_subslice(&raw, b"\r\n\r\n") {
            break position;
        }
        if raw.len() > 32 * 1024 {
            return Err("input socket response head is too large".to_string());
        }
        match stream.read(&mut buffer) {
            Ok(0) => return Err("input socket refused the upgrade".to_string()),
            Ok(read) => raw.extend_from_slice(&buffer[..read]),
            Err(error) if is_idle(&error) => continue,
            Err(error) => return Err(error.to_string()),
        }
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if status != 101 {
        return Err(format!("input socket upgrade refused ({status})"));
    }
    Ok((stream, raw[split + 4..].to_vec()))
}

fn parse_frame(buffer: &mut Vec<u8>) -> Result<Option<WsFrame>, String> {
    if buffer.len() < 2 {
        return Ok(None);
    }
    let first = buffer[0];
    let second = buffer[1];
    let fin = first & 0x80 != 0;
    let opcode = first & 0x0f;
    let masked = second & 0x80 != 0;
    if first & 0x70 != 0 {
        return Err("unexpected reserved websocket bits".to_string());
    }
    let mut length = usize::from(second & 0x7f);
    let mut offset = 2usize;
    if length == 126 {
        if buffer.len() < 4 {
            return Ok(None);
        }
        length = usize::from(u16::from_be_bytes([buffer[2], buffer[3]]));
        offset = 4;
    } else if length == 127 {
        if buffer.len() < 10 {
            return Ok(None);
        }
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&buffer[2..10]);
        let long = u64::from_be_bytes(bytes);
        length = usize::try_from(long).map_err(|_| "websocket frame is too long".to_string())?;
        offset = 10;
    }
    if length > WS_MAX_MESSAGE_BYTES {
        return Err("websocket frame is too large".to_string());
    }
    let mask_offset = offset;
    if masked {
        offset += 4;
    }
    if buffer.len() < offset.saturating_add(length) {
        return Ok(None);
    }
    let mut payload = buffer[offset..offset + length].to_vec();
    if masked {
        let mask = [buffer[mask_offset], buffer[mask_offset + 1], buffer[mask_offset + 2], buffer[mask_offset + 3]];
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    buffer.drain(..offset + length);
    Ok(Some(WsFrame { fin, opcode, payload }))
}

fn send_masked_frame(writer: &Mutex<Option<TcpStream>>, opcode: u8, payload: &[u8]) -> Result<(), String> {
    let mut guard = writer.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(stream) = guard.as_mut() else {
        return Err("Input socket is not connected".to_string());
    };
    let mut header = Vec::with_capacity(14);
    header.push(0x80 | opcode);
    if payload.len() < 126 {
        header.push(0x80 | u8::try_from(payload.len()).unwrap_or(125));
    } else if payload.len() <= usize::from(u16::MAX) {
        header.push(0x80 | 126);
        header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        header.push(0x80 | 127);
        header.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    let random = *uuid::Uuid::new_v4().as_bytes();
    let mask = [random[0], random[1], random[2], random[3]];
    header.extend_from_slice(&mask);
    let mut masked = Vec::with_capacity(payload.len());
    for (index, byte) in payload.iter().enumerate() {
        masked.push(byte ^ mask[index % 4]);
    }
    stream.write_all(&header).map_err(|error| error.to_string())?;
    stream.write_all(&masked).map_err(|error| error.to_string())?;
    let _ignored = stream.flush();
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn is_idle(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
    )
}
