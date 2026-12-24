//! Rust-only: a browser frees a closed `WebSocket` by itself. Here every refused, closed or stopped
//! input connection has to give its descriptor back, or a viewer left open while the hub refuses it
//! uses up the app's open files at one a second.
//!
//! Descriptors belong to the whole process and other tests open theirs at the same time, so each
//! check runs in a child process of its own.

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use aiden_devices::client::{
    AbortSignal, CanvasImage, DEVICE_STREAM_RETRY_DELAY_MS, DecoderRef, DeviceFrameSink, DeviceScreen,
    DeviceStreamClient, DeviceStreamEvents, DeviceStreamStatus, DeviceStreamTarget, EncodedChunk, EncodedChunkType,
    LoopbackRuntimeHandle, LoopbackStreamRuntime, StreamResponse, StreamRuntime, StreamSocket, VideoDecoderConfig,
};
use aiden_devices::shared::{DevicePlatform, DeviceStreamGrant};

const CHILD_MARKER: &str = ".aiden-stream-descriptors-child";
/// How many input connections end before the count is taken.
const ATTEMPTS: usize = 24;
/// The most a client may hold between two attempts: its input socket and its picture request.
const IN_USE: usize = 2;

fn descriptors() -> usize {
    std::fs::read_dir("/dev/fd").expect("the descriptor folder").count()
}

/// The loopback runtime with a video decoder, which an Android stream requires, and a short retry wait.
struct QuickRuntime(LoopbackStreamRuntime);

impl StreamRuntime for QuickRuntime {
    fn fetch(&mut self, url: &str, signal: AbortSignal, callback: Box<dyn FnOnce(Result<StreamResponse, String>)>) {
        self.0.fetch(url, signal, callback);
    }
    fn create_socket(&mut self, url: &str) -> Rc<RefCell<dyn StreamSocket>> {
        self.0.create_socket(url)
    }
    fn has_webcodecs(&self) -> bool {
        true
    }
    fn has_image_bitmap(&self) -> bool {
        self.0.has_image_bitmap()
    }
    fn is_config_supported(&mut self, config: &VideoDecoderConfig, callback: Box<dyn FnOnce(bool)>) {
        self.0.is_config_supported(config, callback);
    }
    fn create_video_decoder(&mut self, output: Box<dyn FnMut(CanvasImage)>, error: Box<dyn FnMut()>) -> DecoderRef {
        self.0.create_video_decoder(output, error)
    }
    fn create_chunk(&mut self, kind: EncodedChunkType, timestamp: u64, data: Vec<u8>) -> EncodedChunk {
        self.0.create_chunk(kind, timestamp, data)
    }
    fn create_image_bitmap(&mut self, bytes: Vec<u8>, callback: Box<dyn FnOnce(Result<CanvasImage, String>)>) {
        self.0.create_image_bitmap(bytes, callback);
    }
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        self.0.set_timeout(callback, if ms == DEVICE_STREAM_RETRY_DELAY_MS { 20 } else { ms })
    }
    fn clear_timeout(&mut self, timer: u64) {
        self.0.clear_timeout(timer);
    }
    fn now_ms(&self) -> i64 {
        self.0.now_ms()
    }
}

struct Disconnects(Rc<Cell<usize>>);

impl DeviceStreamEvents for Disconnects {
    fn on_status(&self, _status: DeviceStreamStatus, _detail: Option<&str>) {}
    fn on_screen(&self, _screen: DeviceScreen) {}
    fn on_unauthorized(&self) {}
    fn on_mjpeg_fallback(&self, _url: &str) {}
    fn on_input_connected(&self, connected: bool, _detail: Option<&str>) {
        if !connected {
            self.0.set(self.0.get() + 1);
        }
    }
}

struct AcceptSink;

impl DeviceFrameSink for AcceptSink {
    fn present(&self, _source: &CanvasImage, _width: u32, _height: u32) -> bool {
        true
    }
}

/// A hub that answers 503 to everything but Android's socket, which it opens and closes at once
/// with a close frame, so that the client sees no error.
fn start_hub() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || listener.incoming().flatten().for_each(answer));
    address
}

fn answer(mut stream: TcpStream) {
    drop(stream.set_read_timeout(Some(Duration::from_secs(2))));
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return,
        }
    }
    let answer: &[u8] = if head.starts_with(b"GET /vendor/serve-emu/ws?") {
        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n\x88\x02\x03\xe8"
    } else {
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    };
    drop(stream.write_all(answer));
}

#[expect(clippy::disallowed_methods, reason = "real elapsed time while pumping the loopback runtime")]
fn pump_until(pump: &LoopbackRuntimeHandle, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() && Instant::now() < deadline {
        pump.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    done()
}

fn assert_input_connections_are_given_back(platform: Option<DevicePlatform>) {
    let origin = format!("http://{}", start_hub());
    let loopback = LoopbackStreamRuntime::new();
    let pump = loopback.handle();
    let ended = Rc::new(Cell::new(0));
    let target = DeviceStreamTarget {
        host_id: "local".to_string(),
        device_id: "ABCD-1234".to_string(),
        prefer_mjpeg: platform.is_none(),
        grant: DeviceStreamGrant { origin, token: "tok".to_string(), expires_at: 4_000_000_000_000 },
        platform,
        panel_id: None,
        video_only: false,
        grants: None,
    };
    let before = descriptors();
    let client = DeviceStreamClient::new(
        target,
        Rc::new(AcceptSink),
        Rc::new(Disconnects(Rc::clone(&ended))),
        Rc::new(RefCell::new(QuickRuntime(loopback))),
    );
    client.start();
    assert!(pump_until(&pump, || ended.get() >= ATTEMPTS), "only {} connections ended", ended.get());
    // The hub's own end of a connection may still be open for a moment.
    let limit = before + 2 * IN_USE;
    assert!(
        pump_until(&pump, || descriptors() <= limit),
        "{} connections ended: {before} descriptors before, {} now",
        ended.get(),
        descriptors()
    );
    // The client stays, stopped, as a viewer that is still open does.
    client.stop();
    assert!(
        pump_until(&pump, || descriptors() <= before),
        "stopped: {before} descriptors before, {} now",
        descriptors()
    );
    client.stop();
    std::fs::write("finished", "yes").expect("report to the parent");
}

fn run_child(test: &str) {
    let dir = tempfile::tempdir().expect("marker dir");
    std::fs::write(dir.path().join(CHILD_MARKER), "").expect("write child marker");
    let output = std::process::Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", test, "--nocapture"])
        .current_dir(dir.path())
        .output()
        .expect("spawn the child");
    let log = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{test} failed:\n{log}");
    assert_eq!(std::fs::read_to_string(dir.path().join("finished")).unwrap_or_default(), "yes", "{test}:\n{log}");
}

#[test]
fn a_refused_input_socket_gives_its_descriptor_back_before_the_next_try() {
    run_child("lib_device_stream_descriptors::refused_input_child");
}

#[test]
fn refused_input_child() {
    if Path::new(CHILD_MARKER).exists() {
        assert_input_connections_are_given_back(None);
    }
}

#[test]
fn an_android_socket_the_hub_closes_without_an_error_gives_its_descriptor_back() {
    run_child("lib_device_stream_descriptors::closed_android_child");
}

#[test]
fn closed_android_child() {
    if Path::new(CHILD_MARKER).exists() {
        assert_input_connections_are_given_back(Some(DevicePlatform::Android));
    }
}
