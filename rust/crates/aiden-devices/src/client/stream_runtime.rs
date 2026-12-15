//! Injectable asynchronous services for the device stream client: abort signals, fetch/stream
//! bodies, WebSockets, video decoders, image decoding and timers. The browser runtime wires real
//! implementations; tests drive deterministic fakes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Default)]
pub struct AbortSignal {
    inner: Rc<AbortSignalInner>,
}

#[derive(Default)]
struct AbortSignalInner {
    aborted: Cell<bool>,
    listeners: RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl AbortSignal {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn abort(&self) {
        if self.inner.aborted.replace(true) {
            return;
        }
        let listeners = std::mem::take(&mut *self.inner.listeners.borrow_mut());
        for listener in listeners {
            listener();
        }
    }
    pub fn is_aborted(&self) -> bool {
        self.inner.aborted.get()
    }
    pub fn on_abort(&self, callback: impl FnOnce() + 'static) {
        if self.is_aborted() {
            callback();
            return;
        }
        self.inner.listeners.borrow_mut().push(Box::new(callback));
    }
}

/// A frame source for the stream client. The device_3d `CanvasImage` is re-used so a decoded frame
/// has the same identity when presented to the viewer.
pub use crate::device_3d::scene::CanvasImage;

/// The callback of one streaming body read: the next chunk, end of stream, or an error.
pub type BodyReadCallback = Box<dyn FnOnce(Result<Option<Vec<u8>>, String>)>;

/// A streaming response body. The reader is pulled one chunk at a time; cancel releases it.
pub trait StreamBody {
    fn read(&mut self, callback: BodyReadCallback);
    fn cancel(&mut self, callback: Box<dyn FnOnce()>);
}

pub struct StreamResponse {
    pub status: u16,
    pub body: Option<Box<dyn StreamBody>>,
}

impl StreamResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketMessage {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Debug, Clone)]
pub enum SocketSend {
    Binary(Vec<u8>),
    Text(String),
}

pub const SOCKET_OPEN: i32 = 1;

pub type OpenHandler = Rc<dyn Fn()>;
pub type MessageHandler = Rc<dyn Fn(SocketMessage)>;
pub type CloseHandler = Rc<dyn Fn(u16, String)>;
pub type ErrorHandler = Rc<dyn Fn()>;

/// A WebSocket-like socket. Handlers are assignable and may be detached (`None`).
pub trait StreamSocket {
    fn ready_state(&self) -> i32;
    fn set_binary_type_arraybuffer(&mut self);
    fn send(&mut self, data: SocketSend);
    fn close(&mut self);
    fn set_on_open(&mut self, handler: Option<OpenHandler>);
    fn set_on_message(&mut self, handler: Option<MessageHandler>);
    fn set_on_close(&mut self, handler: Option<CloseHandler>);
    fn set_on_error(&mut self, handler: Option<ErrorHandler>);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoDecoderConfig {
    pub codec: String,
    pub description: Option<Vec<u8>>,
    pub optimize_for_latency: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodedChunkType {
    Key,
    Delta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedChunk {
    pub kind: EncodedChunkType,
    pub timestamp: u64,
    pub data: Vec<u8>,
}

pub trait VideoDecoderLike {
    fn state(&self) -> String;
    fn decode_queue_size(&self) -> usize;
    fn configure(&mut self, config: &VideoDecoderConfig) -> Result<(), String>;
    fn decode(&mut self, chunk: EncodedChunk) -> Result<(), String>;
    fn close(&mut self);
}

/// The stream client's output sink: a borrowed frame, released by the producer after `present`.
pub trait DeviceFrameSink {
    fn present(&self, source: &CanvasImage, width: u32, height: u32) -> bool;
}

pub type DecoderRef = Rc<RefCell<dyn VideoDecoderLike>>;

/// Injectable stream services. All async operations report through callbacks so a host can run
/// them on browser promises, Tokio, or a deterministic test clock.
pub trait StreamRuntime {
    fn fetch(&mut self, url: &str, signal: AbortSignal, callback: Box<dyn FnOnce(Result<StreamResponse, String>)>);
    fn create_socket(&mut self, url: &str) -> Rc<RefCell<dyn StreamSocket>>;
    fn has_webcodecs(&self) -> bool;
    fn has_image_bitmap(&self) -> bool;
    fn is_config_supported(&mut self, config: &VideoDecoderConfig, callback: Box<dyn FnOnce(bool)>);
    fn create_video_decoder(&mut self, output: Box<dyn FnMut(CanvasImage)>, error: Box<dyn FnMut()>) -> DecoderRef;
    fn create_chunk(&mut self, kind: EncodedChunkType, timestamp: u64, data: Vec<u8>) -> EncodedChunk;
    fn create_image_bitmap(&mut self, bytes: Vec<u8>, callback: Box<dyn FnOnce(Result<CanvasImage, String>)>);
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64;
    fn clear_timeout(&mut self, timer: u64);
    fn now_ms(&self) -> i64;
}
