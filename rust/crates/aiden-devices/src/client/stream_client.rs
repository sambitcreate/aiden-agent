//! Callback-driven simulator/emulator stream client. Port of `renderer/lib/device-stream.ts`.
//!
//! iOS (`serve-sim`) uses an HTTP AVCC stream plus a helper input WebSocket that pushes screen
//! configs. Android (`serve-emu`) uses one WebSocket carrying SEMU-framed H.264 access units down
//! and JSON gestures up. The connection lifecycle is injectable through [`StreamRuntime`].

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use crate::client::duo_stream::{DuoFeed, DuoFeedEvents, DuoPanelFeedId, DuoPanelFeeds, DuoPanelHost, DuoPanelSinks};
use crate::client::fold_duo::{DUO_CONTROL_TIMEOUT_MS, DuoCommand, DuoControl, DuoControlState, DuoPose, DuoRequest};
use crate::client::grant::DeviceGrantSource;
use crate::client::multitouch::MultiTouchPhase;
use crate::client::stream_core::{
    AvccDemuxer, DeviceScreen, SemuPacket, android_key_message, android_multi_touch_messages, avc_codec_string,
    device_hub_url, hid_usage_for_code, parse_semu_packet, scan_access_unit,
};
use crate::client::stream_runtime::{
    AbortSignal, CanvasImage, DecoderRef, DeviceFrameSink, EncodedChunkType, SOCKET_OPEN, SocketMessage, SocketSend,
    StreamBody, StreamResponse, StreamRuntime, StreamSocket, VideoDecoderConfig,
};
use crate::shared::{DeviceOrientationValue, DevicePlatform, DeviceStreamGrant};
use serde_json::{Value, json};

pub const DEVICE_STREAM_RETRY_DELAY_MS: u64 = 1_000;
pub const DEVICE_STREAM_GRANT_EXPIRY_MARGIN_MS: i64 = 5_000;
pub const DEVICE_STREAM_FIRST_FRAME_TIMEOUT_MS: u64 = 15_000;
pub const DEVICE_STREAM_MJPEG_CHECK_MS: u64 = 250;
pub const DEVICE_STREAM_PRIME_TIMEOUT_MS: u64 = 2_000;
const FRAME_DURATION_US: u64 = 16_667;
const SOFT_DECODE_QUEUE: usize = 8;

pub const IOS_MSG_TOUCH: u8 = 0x03;
pub const IOS_MSG_BUTTON: u8 = 0x04;
pub const IOS_MSG_MULTI_TOUCH: u8 = 0x05;
pub const IOS_MSG_KEY: u8 = 0x06;
pub const IOS_MSG_ORIENTATION: u8 = 0x07;
pub const IOS_MSG_HARDWARE_KEYBOARD: u8 = 0x0d;
pub const IOS_TAG_SCREEN_CONFIG: u8 = 0x82;
pub const IOS_MSG_DUO_CONTROL: u8 = 0x10;
pub const IOS_TAG_CONTROL_REPLY: u8 = 0x90;
pub const BOT_COMPUTER_VIEWER_SCROLL_TAG: u8 = 0x20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStreamStatus {
    Connecting,
    Streaming,
    Error,
}

impl DeviceStreamStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Streaming => "streaming",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceKeyDetail {
    pub key: String,
    pub meta_key: bool,
    pub ctrl_key: bool,
}

impl DeviceKeyDetail {
    pub fn new(key: &str) -> Self {
        Self { key: key.to_string(), meta_key: false, ctrl_key: false }
    }
    pub fn meta(mut self) -> Self {
        self.meta_key = true;
        self
    }
    pub fn ctrl(mut self) -> Self {
        self.ctrl_key = true;
        self
    }
}

/// The serve-emu gesture for one key press: Escape is Back, editing and navigation keys are
/// keycodes, printable characters are text. Releases and shortcuts send nothing.
pub fn android_key_message_for(detail: &DeviceKeyDetail, phase: &str) -> Option<String> {
    if phase != "down" {
        return None;
    }
    android_key_message(&detail.key, detail.meta_key || detail.ctrl_key)
}

pub trait DeviceStreamEvents {
    fn on_status(&self, status: DeviceStreamStatus, detail: Option<&str>);
    fn on_screen(&self, screen: DeviceScreen);
    fn on_unauthorized(&self);
    fn on_mjpeg_fallback(&self, url: &str);
    fn on_input_connected(&self, connected: bool, detail: Option<&str>);
    fn on_duo_control(&self, _state: &DuoControlState) {}
    fn on_duo_unavailable(&self, _detail: Option<&str>) {}
}

#[derive(Clone)]
pub struct DeviceStreamTarget {
    pub host_id: String,
    pub device_id: String,
    pub grant: DeviceStreamGrant,
    pub platform: Option<DevicePlatform>,
    pub prefer_mjpeg: bool,
    /// Internal iPhone Duo fixed-display feed.
    pub panel_id: Option<DuoPanelFeedId>,
    /// Internal feeds decode video only and share their parent's input socket.
    pub video_only: bool,
    /// Mints grants for connections opened after start (Duo display feeds).
    pub grants: Option<DeviceGrantSource>,
}

/// A display the stream client can observe in the MJPEG fallback path.
pub trait MjpegImage {
    fn natural_width(&self) -> u32;
    fn natural_height(&self) -> u32;
    fn set_src(&self, src: &str);
    fn remove_src(&self);
    fn add_listener(&self, event: MjpegImageEvent, listener: Rc<dyn Fn()>);
    fn remove_listener(&self, event: MjpegImageEvent, listener: Rc<dyn Fn()>);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MjpegImageEvent {
    Load,
    Error,
}

#[derive(Clone, Default)]
pub(crate) struct Executor {
    inner: Rc<RefCell<ExecutorInner>>,
}

#[derive(Default)]
struct ExecutorInner {
    queue: VecDeque<Box<dyn FnOnce()>>,
    draining: bool,
}

impl Executor {
    pub(crate) fn spawn(&self, task: impl FnOnce() + 'static) {
        let drain = {
            let mut inner = self.inner.borrow_mut();
            inner.queue.push_back(Box::new(task));
            if inner.draining {
                false
            } else {
                inner.draining = true;
                true
            }
        };
        if !drain {
            return;
        }
        loop {
            let next = { self.inner.borrow_mut().queue.pop_front() };
            let Some(task) = next else { break };
            task();
        }
        self.inner.borrow_mut().draining = false;
    }
}

fn encode_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

fn orientation_str(orientation: DeviceOrientationValue) -> &'static str {
    match orientation {
        DeviceOrientationValue::Portrait => "portrait",
        DeviceOrientationValue::LandscapeLeft => "landscape_left",
        DeviceOrientationValue::PortraitUpsideDown => "portrait_upside_down",
        DeviceOrientationValue::LandscapeRight => "landscape_right",
    }
}

fn pose_str(pose: DuoPose) -> &'static str {
    match pose {
        DuoPose::Closed => "closed",
        DuoPose::Book => "book",
        DuoPose::Open => "open",
        DuoPose::Laptop => "laptop",
        DuoPose::Tent => "tent",
    }
}

fn parse_pose(value: &Value) -> Option<DuoPose> {
    match value.as_str()? {
        "closed" => Some(DuoPose::Closed),
        "book" => Some(DuoPose::Book),
        "open" => Some(DuoPose::Open),
        "laptop" => Some(DuoPose::Laptop),
        "tent" => Some(DuoPose::Tent),
        _ => None,
    }
}

fn parse_screen_config(value: &Value) -> Option<DeviceScreen> {
    let record = value.as_object()?;
    let width = record.get("width")?.as_f64()?;
    let height = record.get("height")?.as_f64()?;
    if !width.is_finite() || width <= 0.0 || !height.is_finite() || height <= 0.0 {
        return None;
    }
    let orientation = DeviceOrientationValue::parse(record.get("orientation")?.as_str()?)?;
    let mut screen = DeviceScreen::new(width, height, orientation);
    if let Some(screen_id) = record.get("screenId").and_then(Value::as_f64).filter(|value| value.is_finite()) {
        screen.screen_id = Some(screen_id);
    }
    if let Some(flag) = record.get("supportsHingeAngle").and_then(Value::as_bool) {
        screen.supports_hinge_angle = Some(flag);
    }
    if let Some(flag) = record.get("supportsPhysicalOrientation").and_then(Value::as_bool) {
        screen.supports_physical_orientation = Some(flag);
    }
    if let Some(flag) = record.get("tableMode").and_then(Value::as_bool) {
        screen.table_mode = Some(flag);
    }
    if let Some(flag) = record.get("tableModeAvailable").and_then(Value::as_bool) {
        screen.table_mode_available = Some(flag);
    }
    if let Some(angle) = record.get("hingeAngle").and_then(Value::as_f64)
        && angle.is_finite()
        && (0.0..=180.0).contains(&angle)
    {
        screen.hinge_angle = Some(angle);
    }
    if let Some(pose) = record.get("hingePose") {
        if pose.is_null() {
            screen.hinge_pose = None;
        } else if let Some(parsed) = parse_pose(pose) {
            screen.hinge_pose = Some(parsed);
        }
    }
    Some(screen)
}

type ConfigureDone = Box<dyn FnOnce(&mut ClientInner, bool) + 'static>;

struct ControlReply {
    request_id: u64,
    ok: bool,
    error: Option<String>,
}

fn parse_control_reply(value: &Value) -> Option<ControlReply> {
    let record = value.as_object()?;
    let request_id = record.get("requestId")?.as_f64()?;
    if !request_id.is_finite() || request_id.fract() != 0.0 || request_id < 0.0 {
        return None;
    }
    let ok = record.get("ok")?.as_bool()?;
    let error = record.get("error").and_then(Value::as_str).map(str::to_owned);
    Some(ControlReply { request_id: request_id as u64, ok, error })
}

fn is_video_session_message(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| value.get("type").and_then(Value::as_str).map(|v| v == "video-session"))
        .unwrap_or(false)
}

fn duo_command_json(command: DuoCommand) -> Value {
    match command {
        DuoCommand::Angle(value) => json!({ "control": "angle", "value": value }),
        DuoCommand::Pose(pose) => json!({ "control": "pose", "value": pose_str(pose) }),
        DuoCommand::Table(value) => json!({ "control": "table", "value": value }),
        DuoCommand::Physical(face_up) => {
            json!({ "control": "physical", "value": if face_up { "faceup" } else { "facedown" } })
        }
        DuoCommand::Orientation(orientation) => {
            json!({ "control": "orientation", "value": orientation_str(orientation) })
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryChannel {
    Video,
    Input,
}

#[derive(Clone, Copy)]
enum RetryAction {
    ReadVideo,
    ConnectInput,
    ConnectAndroid,
}

#[derive(Clone)]
struct SocketState {
    id: u64,
    handle: Rc<RefCell<dyn StreamSocket>>,
}

struct Controller {
    id: u64,
    signal: AbortSignal,
}

struct VideoFeedState {
    feed_generation: u64,
    demuxer: AvccDemuxer,
    body: Option<Box<dyn StreamBody>>,
    chunks: VecDeque<crate::client::stream_core::AvccChunk>,
    waiting_configure: bool,
}

struct ClientDuoHost {
    client: Weak<RefCell<ClientInner>>,
    executor: Executor,
    runtime: Rc<RefCell<dyn StreamRuntime>>,
    target: DeviceStreamTarget,
    events: Rc<dyn DeviceStreamEvents>,
    sink: Rc<dyn DeviceFrameSink>,
    screen_cell: Rc<Cell<Option<DeviceScreen>>>,
    can_attach_cell: Rc<Cell<bool>>,
}

struct HostPrimarySink {
    client: Weak<RefCell<ClientInner>>,
    executor: Executor,
    sink: Rc<dyn DeviceFrameSink>,
}

impl DeviceFrameSink for HostPrimarySink {
    fn present(&self, source: &CanvasImage, width: u32, height: u32) -> bool {
        let presented = self.sink.present(source, width, height);
        if presented && let Some(client) = self.client.upgrade() {
            let executor = self.executor.clone();
            executor.spawn(move || {
                client.borrow_mut().frame_received();
            });
        }
        presented
    }
}

impl DuoPanelHost for ClientDuoHost {
    fn screen(&self) -> Option<DeviceScreen> {
        self.screen_cell.get()
    }
    fn can_attach(&self) -> bool {
        self.can_attach_cell.get()
    }
    fn primary(&self) -> Rc<dyn DeviceFrameSink> {
        Rc::new(HostPrimarySink {
            client: self.client.clone(),
            executor: self.executor.clone(),
            sink: self.sink.clone(),
        })
    }
    fn pause_primary_video(&self) {
        let weak = self.client.clone();
        let executor = self.executor.clone();
        executor.spawn(move || {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().pause_primary_video();
            }
        });
    }
    fn resume_primary_video(&self) {
        let weak = self.client.clone();
        let executor = self.executor.clone();
        executor.spawn(move || {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().resume_primary_video();
            }
        });
    }
    fn open_feed(
        &self,
        panel: Option<DuoPanelFeedId>,
        sink: Rc<dyn DeviceFrameSink>,
        events: Rc<dyn DuoFeedEvents>,
    ) -> Rc<dyn DuoFeed> {
        Rc::new(PanelFeed::new(self.target.clone(), panel, sink, events, self.runtime.clone(), self.executor.clone()))
    }
    fn on_unavailable(&self, detail: Option<&str>) {
        self.events.on_duo_unavailable(detail);
    }
    fn on_unauthorized(&self) {
        self.events.on_duo_unavailable(Some("The iPhone Duo display stream refused access."));
    }
}

struct ChildFeedEvents {
    shared: Rc<PanelFeedShared>,
    token: u64,
}

struct PanelFeedShared {
    target: DeviceStreamTarget,
    panel_id: Option<DuoPanelFeedId>,
    sink: Rc<dyn DeviceFrameSink>,
    events: Rc<dyn DuoFeedEvents>,
    runtime: Rc<RefCell<dyn StreamRuntime>>,
    executor: Executor,
    closed: Cell<bool>,
    renewed: Cell<bool>,
    client: RefCell<Option<DeviceStreamClient>>,
    client_token: Cell<u64>,
    next_token: Cell<u64>,
}

impl PanelFeedShared {
    fn open(self: &Rc<Self>) {
        let shared = Rc::clone(self);
        self.executor.spawn(move || {
            if shared.closed.get() {
                return;
            }
            let Some(grants) = shared.target.grants.clone() else {
                let grant = shared.target.grant.clone();
                shared.open_with_grant(Ok(grant));
                return;
            };
            let shared_for_cb = Rc::clone(&shared);
            grants.get(Box::new(move |result| {
                let shared_for_task = Rc::clone(&shared_for_cb);
                shared_for_cb.executor.spawn(move || {
                    shared_for_task.open_with_grant(result);
                });
            }));
        });
    }

    fn open_with_grant(self: &Rc<Self>, result: Result<DeviceStreamGrant, String>) {
        if self.closed.get() {
            return;
        }
        let fresh = match result {
            Ok(grant) => grant,
            Err(error) => {
                self.events.on_status(DeviceStreamStatus::Error, Some(&error));
                return;
            }
        };
        let mut target = self.target.clone();
        target.grant = fresh;
        if let Some(panel) = self.panel_id {
            target.panel_id = Some(panel);
        }
        target.video_only = true;
        self.next_token.set(self.next_token.get() + 1);
        let token = self.next_token.get();
        let events: Rc<dyn DeviceStreamEvents> = Rc::new(ChildFeedEvents { shared: Rc::clone(self), token });
        let sink = self.sink.clone();
        let runtime = self.runtime.clone();
        let child = DeviceStreamClient::new(target, sink, events, runtime);
        self.client_token.set(token);
        *self.client.borrow_mut() = Some(child.clone());
        child.start();
    }

    fn handle_unauthorized(self: &Rc<Self>, token: u64) {
        if self.client_token.get() == token {
            *self.client.borrow_mut() = None;
        }
        if self.closed.get() {
            return;
        }
        let has_grants = self.target.grants.is_some();
        if !has_grants || self.renewed.get() {
            self.events.on_unauthorized();
            return;
        }
        self.renewed.set(true);
        if let Some(grants) = &self.target.grants {
            grants.invalidate();
        }
        self.open();
    }
}

impl DuoFeedEvents for ChildFeedEvents {
    fn on_status(&self, status: DeviceStreamStatus, detail: Option<&str>) {
        if status == DeviceStreamStatus::Streaming {
            self.shared.renewed.set(false);
        }
        self.shared.events.on_status(status, detail);
    }
    fn on_unauthorized(&self) {
        self.shared.handle_unauthorized(self.token);
    }
}

impl DeviceStreamEvents for ChildFeedEvents {
    fn on_status(&self, status: DeviceStreamStatus, detail: Option<&str>) {
        if status == DeviceStreamStatus::Streaming {
            self.shared.renewed.set(false);
        }
        self.shared.events.on_status(status, detail);
    }
    fn on_screen(&self, _screen: DeviceScreen) {}
    fn on_unauthorized(&self) {
        self.shared.handle_unauthorized(self.token);
    }
    fn on_mjpeg_fallback(&self, _url: &str) {}
    fn on_input_connected(&self, _connected: bool, _detail: Option<&str>) {}
}

struct PanelFeed {
    shared: Rc<PanelFeedShared>,
}

impl PanelFeed {
    fn new(
        target: DeviceStreamTarget,
        panel_id: Option<DuoPanelFeedId>,
        sink: Rc<dyn DeviceFrameSink>,
        events: Rc<dyn DuoFeedEvents>,
        runtime: Rc<RefCell<dyn StreamRuntime>>,
        executor: Executor,
    ) -> Self {
        Self {
            shared: Rc::new(PanelFeedShared {
                target,
                panel_id,
                sink,
                events,
                runtime,
                executor,
                closed: Cell::new(true),
                renewed: Cell::new(false),
                client: RefCell::new(None),
                client_token: Cell::new(0),
                next_token: Cell::new(0),
            }),
        }
    }
}

impl DuoFeed for PanelFeed {
    fn start(&self) {
        if !self.shared.closed.get() {
            return;
        }
        self.shared.closed.set(false);
        self.shared.renewed.set(false);
        self.shared.open();
    }
    fn stop(&self) {
        self.shared.closed.set(true);
        let client = self.shared.client.borrow_mut().take();
        if let Some(client) = client {
            client.stop();
        }
    }
}

struct MjpegObserver {
    client: Weak<RefCell<ClientInner>>,
    executor: Executor,
    runtime: Rc<RefCell<dyn StreamRuntime>>,
    image: Rc<dyn MjpegImage>,
    timer: RefCell<Option<u64>>,
    released: Cell<bool>,
    load_listener: RefCell<Option<Rc<dyn Fn()>>>,
    error_listener: RefCell<Option<Rc<dyn Fn()>>>,
}

impl MjpegObserver {
    fn clear_timer(&self) {
        if let Some(timer) = self.timer.borrow_mut().take() {
            (self.runtime.borrow_mut()).clear_timeout(timer);
        }
    }
    fn check(self: &Rc<Self>) {
        let observer = Rc::clone(self);
        self.executor.spawn(move || {
            observer.check_impl();
        });
    }
    fn check_impl(self: &Rc<Self>) {
        if self.released.get() {
            return;
        }
        let Some(client) = self.client.upgrade() else { return };
        if client.borrow().stopped {
            return;
        }
        self.clear_timer();
        if self.image.natural_width() > 0 && self.image.natural_height() > 0 {
            client.borrow_mut().frame_received();
        } else {
            let observer = Rc::clone(self);
            let executor = self.executor.clone();
            let timer = (self.runtime.borrow_mut()).set_timeout(
                Box::new(move || {
                    let observer = Rc::clone(&observer);
                    executor.spawn(move || observer.check_impl());
                }),
                DEVICE_STREAM_MJPEG_CHECK_MS,
            );
            *self.timer.borrow_mut() = Some(timer);
        }
    }
    fn error(self: &Rc<Self>) {
        let observer = Rc::clone(self);
        self.executor.spawn(move || {
            if observer.released.get() {
                return;
            }
            if let Some(client) = observer.client.upgrade() {
                client.borrow_mut().fail("Could not receive the simulator stream. Reconnect to try again.");
            }
        });
    }
    fn release(&self) {
        if self.released.replace(true) {
            return;
        }
        self.clear_timer();
        if let Some(listener) = self.load_listener.borrow_mut().take() {
            self.image.remove_listener(MjpegImageEvent::Load, listener);
        }
        if let Some(listener) = self.error_listener.borrow_mut().take() {
            self.image.remove_listener(MjpegImageEvent::Error, listener);
        }
        self.image.remove_src();
    }
}

#[derive(Clone)]
pub struct DeviceStreamClient {
    inner: Rc<RefCell<ClientInner>>,
    executor: Executor,
}

struct ClientInner {
    self_weak: Weak<RefCell<ClientInner>>,
    executor: Executor,
    runtime: Rc<RefCell<dyn StreamRuntime>>,
    events: Rc<dyn DeviceStreamEvents>,
    sink: Rc<dyn DeviceFrameSink>,
    target: DeviceStreamTarget,
    android: bool,
    vendor: &'static str,
    device: String,
    use_webcodecs: bool,
    video_path: String,
    grant: DeviceStreamGrant,
    stopped: bool,
    socket: Option<SocketState>,
    next_socket_id: u64,
    controller: Option<Controller>,
    next_controller_id: u64,
    retry_video_timer: Option<u64>,
    retry_input_timer: Option<u64>,
    prime_controller: Option<Controller>,
    prime_timeout: Option<u64>,
    prime_body: Option<Box<dyn StreamBody>>,
    next_prime_id: u64,
    video_decoder: Option<DecoderRef>,
    timestamp: u64,
    awaiting_keyframe: bool,
    screen: Option<DeviceScreen>,
    first_frame: bool,
    configuring: bool,
    mjpeg: bool,
    generation: u64,
    decoder_epoch: u64,
    frame_timer: Option<u64>,
    video_read_timer: Option<u64>,
    mjpeg_image: Option<Rc<dyn MjpegImage>>,
    release_image: Option<Rc<dyn Fn()>>,
    video_generation: u64,
    rotation_cursor: Option<DeviceOrientationValue>,
    pending_orientation: Option<u64>,
    duo_control: DuoControl,
    duo_timer: Option<u64>,
    duo_timer_deadline: Option<i64>,
    video_feed: Option<VideoFeedState>,
    screen_cell: Rc<Cell<Option<DeviceScreen>>>,
    can_attach_cell: Rc<Cell<bool>>,
    duo_panels: DuoPanelFeeds,
}

impl DeviceStreamClient {
    pub fn new(
        target: DeviceStreamTarget,
        sink: Rc<dyn DeviceFrameSink>,
        events: Rc<dyn DeviceStreamEvents>,
        runtime: Rc<RefCell<dyn StreamRuntime>>,
    ) -> Self {
        let platform = target.platform.unwrap_or(DevicePlatform::Ios);
        let android = platform == DevicePlatform::Android;
        let vendor = if android { "/vendor/serve-emu" } else { "/vendor/serve-sim" };
        let device = encode_component(&target.device_id);
        let use_webcodecs = (runtime.borrow()).has_webcodecs() && !target.prefer_mjpeg;
        let panel_suffix = match target.panel_id {
            Some(panel) => format!("/panel/{panel}"),
            None => String::new(),
        };
        let video_path = format!("/helper/{device}{panel_suffix}/stream.avcc");
        let grant = target.grant.clone();
        let executor = Executor::default();
        let screen_cell: Rc<Cell<Option<DeviceScreen>>> = Rc::new(Cell::new(None));
        let can_attach_cell = Rc::new(Cell::new(false));
        let events_for_host = events.clone();
        let sink_for_host = sink.clone();
        let runtime_for_host = runtime.clone();
        let target_for_host = target.clone();
        let inner = Rc::new_cyclic(|weak: &Weak<RefCell<ClientInner>>| {
            let host = Rc::new(ClientDuoHost {
                client: weak.clone(),
                executor: executor.clone(),
                runtime: runtime_for_host,
                target: target_for_host,
                events: events_for_host,
                sink: sink_for_host,
                screen_cell: screen_cell.clone(),
                can_attach_cell: can_attach_cell.clone(),
            });
            let duo_panels = DuoPanelFeeds::new(host);
            RefCell::new(ClientInner {
                self_weak: weak.clone(),
                executor: executor.clone(),
                runtime,
                events,
                sink,
                target,
                android,
                vendor,
                device,
                use_webcodecs,
                video_path,
                grant,
                stopped: true,
                socket: None,
                next_socket_id: 0,
                controller: None,
                next_controller_id: 0,
                retry_video_timer: None,
                retry_input_timer: None,
                prime_controller: None,
                prime_timeout: None,
                prime_body: None,
                next_prime_id: 0,
                video_decoder: None,
                timestamp: 0,
                awaiting_keyframe: true,
                screen: None,
                first_frame: false,
                configuring: false,
                mjpeg: false,
                generation: 0,
                decoder_epoch: 0,
                frame_timer: None,
                video_read_timer: None,
                mjpeg_image: None,
                release_image: None,
                video_generation: 0,
                rotation_cursor: None,
                pending_orientation: None,
                duo_control: DuoControl::default(),
                duo_timer: None,
                duo_timer_deadline: None,
                video_feed: None,
                screen_cell,
                can_attach_cell,
                duo_panels,
            })
        });
        Self { inner, executor }
    }

    fn run(&self, f: impl FnOnce(&mut ClientInner) + 'static) {
        let inner = self.inner.clone();
        self.executor.spawn(move || {
            let mut guard = inner.borrow_mut();
            f(&mut guard);
        });
    }

    pub fn start(&self) {
        self.run(|inner| inner.start());
    }
    pub fn stop(&self) {
        self.run(|inner| inner.stop());
    }
    pub fn set_mjpeg_image(&self, image: Option<Rc<dyn MjpegImage>>) {
        self.run(move |inner| inner.set_mjpeg_image(image));
    }
    pub fn send_touch(&self, phase: &str, x: f64, y: f64) {
        let phase = phase.to_string();
        self.run(move |inner| inner.send_touch(&phase, x, y));
    }
    pub fn send_multi_touch(&self, phase: &str, first: (f64, f64), second: (f64, f64)) {
        let phase = phase.to_string();
        self.run(move |inner| inner.send_multi_touch(&phase, first, second));
    }
    pub fn send_key(&self, code: &str, phase: &str, detail: Option<DeviceKeyDetail>) {
        let (code, phase) = (code.to_string(), phase.to_string());
        self.run(move |inner| inner.send_key(&code, &phase, detail.as_ref()));
    }
    pub fn send_scroll(&self, x: f64, y: f64, delta_x: f64, delta_y: f64) {
        self.run(move |inner| inner.send_scroll(x, y, delta_x, delta_y));
    }
    pub fn press_button(&self, button: &str) {
        let button = button.to_string();
        self.run(move |inner| inner.press_button(&button));
    }
    pub fn rotate(&self) {
        self.run(|inner| inner.rotate());
    }
    pub fn set_orientation(&self, orientation: DeviceOrientationValue) {
        self.run(move |inner| inner.set_orientation(orientation));
    }
    pub fn control_duo(&self, command: DuoCommand) {
        self.run(move |inner| inner.control_duo(command));
    }
    pub fn send_raw_touch(&self, phase: &str, x: f64, y: f64) {
        let phase = phase.to_string();
        self.run(move |inner| inner.send_raw_touch(&phase, x, y));
    }
    pub fn set_duo_panels(&self, panels: Option<Rc<DuoPanelSinks>>) {
        self.run(move |inner| inner.duo_panels.set(panels));
    }
}

impl ClientInner {
    fn callback1<T: 'static, F>(&self, f: F) -> Box<dyn FnOnce(T)>
    where
        F: FnOnce(&mut ClientInner, T) + 'static,
    {
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        Box::new(move |value| {
            executor.spawn(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut guard = inner.borrow_mut();
                    f(&mut guard, value);
                }
            });
        })
    }

    fn repeat0<F>(&self, f: F) -> Rc<dyn Fn()>
    where
        F: Fn(&mut ClientInner) + 'static,
    {
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        let f = Rc::new(f);
        Rc::new(move || {
            let weak = weak.clone();
            let executor = executor.clone();
            let f = f.clone();
            executor.spawn(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut guard = inner.borrow_mut();
                    f(&mut guard);
                }
            });
        })
    }

    fn repeat1<T: 'static, F>(&self, f: F) -> Rc<dyn Fn(T)>
    where
        F: Fn(&mut ClientInner, T) + 'static,
    {
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        let f = Rc::new(f);
        Rc::new(move |value| {
            let weak = weak.clone();
            let executor = executor.clone();
            let f = f.clone();
            executor.spawn(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut guard = inner.borrow_mut();
                    f(&mut guard, value);
                }
            });
        })
    }

    fn repeat2<T: 'static, U: 'static, F>(&self, f: F) -> Rc<dyn Fn(T, U)>
    where
        F: Fn(&mut ClientInner, T, U) + 'static,
    {
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        let f = Rc::new(f);
        Rc::new(move |first, second| {
            let weak = weak.clone();
            let executor = executor.clone();
            let f = f.clone();
            executor.spawn(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut guard = inner.borrow_mut();
                    f(&mut guard, first, second);
                }
            });
        })
    }

    fn now_ms(&self) -> i64 {
        (self.runtime.borrow()).now_ms()
    }

    fn grant_expiring(&self) -> bool {
        self.grant.expires_at - self.now_ms() <= DEVICE_STREAM_GRANT_EXPIRY_MARGIN_MS
    }

    fn refused_grant(&self, code: u16) -> bool {
        code == 1008 || code == 4401 || (code == 1006 && self.grant_expiring())
    }

    fn http_url(&self, path: &str) -> String {
        device_hub_url(&self.grant, &format!("{}{}", self.vendor, path), &self.target.host_id, false)
    }

    fn ws_url(&self, path: &str) -> String {
        device_hub_url(&self.grant, &format!("{}{}", self.vendor, path), &self.target.host_id, true)
    }

    fn mjpeg_url(&self) -> String {
        self.http_url(&format!("/helper/{}/stream.mjpeg", self.device))
    }

    fn schedule_timeout<F>(&self, ms: u64, f: F) -> u64
    where
        F: FnOnce(&mut ClientInner) + 'static,
    {
        // All callbacks run through the executor so runtime reentrancy is queued, never nested.
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        (self.runtime.borrow_mut()).set_timeout(
            Box::new(move || {
                executor.spawn(move || {
                    if let Some(inner) = weak.upgrade() {
                        let mut guard = inner.borrow_mut();
                        f(&mut guard);
                    }
                });
            }),
            ms,
        )
    }

    fn clear_timeout(&self, timer: Option<u64>) {
        if let Some(timer) = timer {
            (self.runtime.borrow_mut()).clear_timeout(timer);
        }
    }

    fn set_status(&self, status: DeviceStreamStatus, detail: Option<&str>) {
        if !self.stopped {
            self.events.on_status(status, detail);
        }
    }

    fn clear_frame_timer(&mut self) {
        let timer = self.frame_timer.take();
        self.clear_timeout(timer);
    }

    fn connecting(&mut self, detail: Option<String>) {
        self.first_frame = false;
        if self.frame_timer.is_none() {
            let timer = self.schedule_timeout(DEVICE_STREAM_FIRST_FRAME_TIMEOUT_MS, |inner| {
                inner.fail("No video received from the simulator. Reconnect to try again.");
            });
            self.frame_timer = Some(timer);
        }
        self.set_status(DeviceStreamStatus::Connecting, detail.as_deref());
    }

    fn frame_received(&mut self) {
        if self.first_frame {
            return;
        }
        self.first_frame = true;
        self.clear_frame_timer();
        self.set_status(DeviceStreamStatus::Streaming, None);
    }

    fn fail(&mut self, detail: &str) {
        if self.stopped {
            return;
        }
        self.stop();
        self.events.on_input_connected(false, Some(detail));
        self.events.on_status(DeviceStreamStatus::Error, Some(detail));
    }

    fn handle_unauthorized(&mut self) {
        self.stop();
        self.events.on_input_connected(false, None);
        self.events.on_unauthorized();
    }

    fn send_socket(&mut self, data: SocketSend) {
        if self.stopped {
            return;
        }
        let Some(socket) = self.socket.as_ref().map(|state| state.handle.clone()) else { return };
        if (socket.borrow()).ready_state() == SOCKET_OPEN {
            (socket.borrow_mut()).send(data);
        }
    }

    fn close_decoder(&mut self) {
        self.decoder_epoch += 1;
        if let Some(decoder) = self.video_decoder.take() {
            (decoder.borrow_mut()).close();
        }
        self.awaiting_keyframe = true;
    }

    fn fall_back_to_mjpeg(&mut self) {
        if self.stopped || self.mjpeg {
            return;
        }
        // A Duo display feed has no image fallback; its owner returns to the flat view.
        if self.target.video_only {
            self.fail("This browser cannot decode the Duo display stream.");
            return;
        }
        self.mjpeg = true;
        if let Some(controller) = self.controller.take() {
            controller.signal.abort();
        }
        self.close_decoder();
        self.connecting(None);
        let url = self.mjpeg_url();
        self.events.on_mjpeg_fallback(&url);
        if self.release_image.is_none() {
            self.observe_mjpeg_image();
        }
    }

    fn paint(&mut self, source: &CanvasImage, width: u32, height: u32) {
        if self.stopped {
            return;
        }
        if self.android
            && self.screen.is_none_or(|screen| screen.width != f64::from(width) || screen.height != f64::from(height))
        {
            let orientation =
                if width > height { DeviceOrientationValue::LandscapeLeft } else { DeviceOrientationValue::Portrait };
            let screen = DeviceScreen::new(f64::from(width), f64::from(height), orientation);
            self.screen = Some(screen);
            self.screen_cell.set(Some(screen));
            self.events.on_screen(screen);
        }
        if !self.sink.present(source, width, height) {
            self.fail("Could not display the simulator stream. Reconnect to try again.");
            return;
        }
        self.frame_received();
    }

    fn make_decoder(&mut self, feed_generation: u64) -> DecoderRef {
        let decoder_slot: Rc<RefCell<Option<DecoderRef>>> = Rc::new(RefCell::new(None));
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        let slot = decoder_slot.clone();
        let output = Box::new(move |frame: CanvasImage| {
            let weak = weak.clone();
            let executor = executor.clone();
            let slot = slot.clone();
            executor.spawn(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut guard = inner.borrow_mut();
                    let current = guard
                        .video_decoder
                        .as_ref()
                        .is_some_and(|active| slot.borrow().as_ref().is_some_and(|own| Rc::ptr_eq(active, own)));
                    if current && feed_generation == guard.video_generation {
                        let (width, height) = (frame.width, frame.height);
                        guard.paint(&frame, width, height);
                    }
                }
                frame.close();
            });
        });
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        let slot = decoder_slot.clone();
        let error = Box::new(move || {
            let weak = weak.clone();
            let executor = executor.clone();
            let slot = slot.clone();
            executor.spawn(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut guard = inner.borrow_mut();
                    let current = guard
                        .video_decoder
                        .as_ref()
                        .is_some_and(|active| slot.borrow().as_ref().is_some_and(|own| Rc::ptr_eq(active, own)));
                    if !guard.stopped && current && feed_generation == guard.video_generation {
                        guard.recover_decoder();
                    }
                }
            });
        });
        let decoder = (self.runtime.borrow_mut()).create_video_decoder(output, error);
        *decoder_slot.borrow_mut() = Some(decoder.clone());
        self.video_decoder = Some(decoder.clone());
        decoder
    }

    fn recover_decoder(&mut self) {
        if !self.android {
            self.fall_back_to_mjpeg();
            return;
        }
        self.close_decoder();
        self.connecting(Some("Video decoder restarted.".to_string()));
        self.request_keyframe();
    }

    fn request_keyframe(&mut self) {
        if self.android
            && self.socket.as_ref().is_some_and(|state| (state.handle.borrow()).ready_state() == SOCKET_OPEN)
        {
            self.send_socket(SocketSend::Text(json!({ "type": "reset-video", "ack": false }).to_string()));
        }
    }

    fn decoder_configured(&self) -> bool {
        self.video_decoder.as_ref().is_some_and(|decoder| (decoder.borrow()).state() == "configured")
    }

    fn is_ios_video_current(&self, lifecycle: u64, feed_generation: u64, controller_id: u64) -> bool {
        !self.stopped
            && self.generation == lifecycle
            && self.video_generation == feed_generation
            && self.controller.as_ref().is_some_and(|controller| controller.id == controller_id)
    }

    fn is_android_socket_current(&self, socket_id: u64) -> bool {
        !self.stopped && self.socket.as_ref().is_some_and(|state| state.id == socket_id)
    }

    fn configure_decoder_async(
        &mut self,
        config: VideoDecoderConfig,
        is_current: Box<dyn Fn(&ClientInner) -> bool + 'static>,
        done: ConfigureDone,
    ) {
        let has_webcodecs = (self.runtime.borrow()).has_webcodecs();
        if !has_webcodecs {
            done(self, false);
            return;
        }
        let epoch = self.decoder_epoch;
        let full = VideoDecoderConfig { optimize_for_latency: true, ..config.clone() };
        let callback_full = full.clone();
        let codec = config.codec.clone();
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        let callback = Box::new(move |supported: bool| {
            executor.spawn(move || {
                let Some(inner) = weak.upgrade() else { return };
                let mut guard = inner.borrow_mut();
                if !is_current(&guard) || epoch != guard.decoder_epoch {
                    return;
                }
                if !supported {
                    if guard.android {
                        guard.fail(&format!("This Mac cannot decode the emulator's {codec} video."));
                    }
                    done(&mut guard, false);
                    return;
                }
                let valid = guard.video_decoder.as_ref().is_some_and(|decoder| (decoder.borrow()).state() != "closed");
                if !valid {
                    let feed_generation = guard.video_generation;
                    guard.make_decoder(feed_generation);
                }
                let result = match guard.video_decoder.as_ref() {
                    Some(decoder) => (decoder.borrow_mut()).configure(&callback_full),
                    None => Err("Decoder unavailable".to_string()),
                };
                match result {
                    Ok(()) => done(&mut guard, true),
                    Err(cause) => {
                        if guard.android {
                            guard.fail(&format!("The emulator video could not be decoded: {cause}"));
                        }
                        done(&mut guard, false);
                    }
                }
            });
        });
        (self.runtime.borrow_mut()).is_config_supported(&full, callback);
    }

    fn decode(&mut self, is_key: bool, data: Vec<u8>, pts: Option<u64>) {
        if !(self.runtime.borrow()).has_webcodecs() {
            return;
        }
        let Some(decoder) = self.video_decoder.clone() else { return };
        if (decoder.borrow()).state() != "configured" {
            return;
        }
        if self.awaiting_keyframe {
            if !is_key {
                return;
            }
            self.awaiting_keyframe = false;
        }
        if (decoder.borrow()).decode_queue_size() > SOFT_DECODE_QUEUE {
            self.recover_decoder();
            return;
        }
        let timestamp = pts.unwrap_or(self.timestamp);
        let kind = if is_key { EncodedChunkType::Key } else { EncodedChunkType::Delta };
        let chunk = (self.runtime.borrow_mut()).create_chunk(kind, timestamp, data);
        match (decoder.borrow_mut()).decode(chunk) {
            Ok(()) => self.timestamp += FRAME_DURATION_US,
            Err(_) => self.recover_decoder(),
        }
    }

    fn clear_retry_timer(&mut self, channel: RetryChannel) {
        match channel {
            RetryChannel::Video => {
                let timer = self.retry_video_timer.take();
                self.clear_timeout(timer);
            }
            RetryChannel::Input => {
                let timer = self.retry_input_timer.take();
                self.clear_timeout(timer);
            }
        }
    }

    fn schedule_retry(&mut self, channel: RetryChannel, action: RetryAction) {
        if self.stopped {
            return;
        }
        let existing = match channel {
            RetryChannel::Video => self.retry_video_timer.is_some(),
            RetryChannel::Input => self.retry_input_timer.is_some(),
        };
        if existing {
            return;
        }
        let timer = self.schedule_timeout(DEVICE_STREAM_RETRY_DELAY_MS, move |inner| {
            inner.clear_retry_timer(channel);
            match action {
                RetryAction::ReadVideo => inner.read_video(),
                RetryAction::ConnectInput => inner.connect_input(),
                RetryAction::ConnectAndroid => inner.connect_android(),
            }
        });
        match channel {
            RetryChannel::Video => self.retry_video_timer = Some(timer),
            RetryChannel::Input => self.retry_input_timer = Some(timer),
        }
    }

    // -----------------------------------------------------------------------
    // iOS AVCC video read loop
    // -----------------------------------------------------------------------

    fn read_video(&mut self) {
        let lifecycle = self.generation;
        self.video_generation += 1;
        let feed_generation = self.video_generation;
        self.next_controller_id += 1;
        let controller_id = self.next_controller_id;
        let signal = AbortSignal::new();
        self.controller = Some(Controller { id: controller_id, signal: signal.clone() });
        self.video_feed = Some(VideoFeedState {
            feed_generation,
            demuxer: AvccDemuxer::default(),
            body: None,
            chunks: VecDeque::new(),
            waiting_configure: false,
        });
        let url = self.http_url(&self.video_path);
        let callback = self.callback1(move |inner, result| {
            inner.on_video_fetch(lifecycle, feed_generation, controller_id, result);
        });
        (self.runtime.borrow_mut()).fetch(&url, signal, callback);
    }

    fn on_video_fetch(
        &mut self,
        lifecycle: u64,
        feed_generation: u64,
        controller_id: u64,
        result: Result<StreamResponse, String>,
    ) {
        if !self.is_ios_video_current(lifecycle, feed_generation, controller_id) {
            if let Ok(response) = result
                && let Some(mut body) = response.body
            {
                body.cancel(Box::new(|| {}));
            }
            return;
        }
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.finish_video_feed(Some(error));
                return;
            }
        };
        if response.status == 401 || response.status == 403 {
            self.handle_unauthorized();
            return;
        }
        if self.target.panel_id.is_some() && matches!(response.status, 400 | 404 | 405 | 410) {
            if let Some(mut body) = response.body {
                body.cancel(Box::new(|| {}));
            }
            self.fail("This Device Hub does not provide fixed Duo display feeds.");
            return;
        }
        if !response.ok() || response.body.is_none() {
            self.finish_video_feed(Some(format!("stream {}", response.status)));
            return;
        }
        if let Some(feed) = self.video_feed.as_mut() {
            feed.body = response.body;
        }
        self.start_video_read(feed_generation);
    }

    fn start_video_read(&mut self, feed_generation: u64) {
        let lifecycle = self.generation;
        let controller_id = self.controller.as_ref().map(|controller| controller.id);
        let timer = self.schedule_timeout(DEVICE_STREAM_FIRST_FRAME_TIMEOUT_MS, move |inner| {
            if let Some(controller_id) = controller_id
                && inner.is_ios_video_current(lifecycle, feed_generation, controller_id)
            {
                inner.fail("The simulator stream stopped receiving video. Reconnect to try again.");
            }
        });
        self.video_read_timer = Some(timer);
        let Some(controller_id) = controller_id else { return };
        let callback = self.callback1(move |inner, result| {
            inner.on_video_read(lifecycle, feed_generation, controller_id, result);
        });
        let Some(feed) = self.video_feed.as_mut() else { return };
        let Some(body) = feed.body.as_mut() else { return };
        body.read(callback);
    }

    fn on_video_read(
        &mut self,
        lifecycle: u64,
        feed_generation: u64,
        controller_id: u64,
        result: Result<Option<Vec<u8>>, String>,
    ) {
        if !self.is_ios_video_current(lifecycle, feed_generation, controller_id) {
            return;
        }
        let read_timer = self.video_read_timer.take();
        self.clear_timeout(read_timer);
        match result {
            Err(error) => self.finish_video_feed(Some(error)),
            Ok(None) => self.finish_video_feed(None),
            Ok(Some(bytes)) => {
                let chunks = {
                    let Some(feed) = self.video_feed.as_mut() else { return };
                    if feed.feed_generation != feed_generation {
                        return;
                    }
                    feed.demuxer.push(&bytes)
                };
                if let Some(feed) = self.video_feed.as_mut() {
                    feed.chunks.extend(chunks);
                }
                self.process_video_chunks(feed_generation);
            }
        }
    }

    fn process_video_chunks(&mut self, feed_generation: u64) {
        loop {
            let Some(controller) = self.controller.as_ref().map(|controller| controller.id) else {
                return;
            };
            let lifecycle = self.generation;
            if !self.is_ios_video_current(lifecycle, feed_generation, controller) {
                return;
            }
            let next = match self.video_feed.as_mut() {
                Some(feed) if feed.feed_generation == feed_generation => {
                    if feed.waiting_configure {
                        return;
                    }
                    feed.chunks.pop_front()
                }
                _ => return,
            };
            let Some(chunk) = next else {
                self.start_video_read(feed_generation);
                return;
            };
            match chunk.kind {
                crate::client::stream_core::AvccChunkKind::Seed => {
                    if !(self.runtime.borrow()).has_image_bitmap() {
                        continue;
                    }
                    let weak = self.self_weak.clone();
                    let executor = self.executor.clone();
                    let lifecycle = self.generation;
                    let callback = Box::new(move |result: Result<CanvasImage, String>| {
                        executor.spawn(move || {
                            if let Some(inner) = weak.upgrade() {
                                let mut guard = inner.borrow_mut();
                                let current = guard.is_ios_video_current(lifecycle, feed_generation, controller);
                                if let Ok(bitmap) = result {
                                    if current {
                                        let width = bitmap.width;
                                        let height = bitmap.height;
                                        guard.paint(&bitmap, width, height);
                                    }
                                    bitmap.close();
                                }
                            } else if let Ok(bitmap) = result {
                                bitmap.close();
                            }
                        });
                    });
                    (self.runtime.borrow_mut()).create_image_bitmap(chunk.payload, callback);
                }
                crate::client::stream_core::AvccChunkKind::Description => {
                    self.awaiting_keyframe = true;
                    let codec = avc_codec_string(&chunk.payload);
                    let config = VideoDecoderConfig {
                        codec: codec.clone(),
                        description: Some(chunk.payload),
                        optimize_for_latency: true,
                    };
                    let lifecycle = self.generation;
                    let controller_id = controller;
                    let context_generation = feed_generation;
                    let is_current = Box::new(move |inner: &ClientInner| {
                        inner.is_ios_video_current(lifecycle, context_generation, controller_id)
                    });
                    let done: ConfigureDone = Box::new(move |inner, configured| {
                        let current = inner.is_ios_video_current(lifecycle, context_generation, controller_id);
                        if !current {
                            return;
                        }
                        if let Some(feed) = inner.video_feed.as_mut() {
                            feed.waiting_configure = false;
                        }
                        if configured {
                            inner.process_video_chunks(context_generation);
                            return;
                        }
                        let video_only = inner.target.video_only;
                        let body = inner.video_feed.as_mut().and_then(|feed| feed.body.take());
                        if let Some(mut body) = body {
                            let weak = inner.self_weak.clone();
                            let executor = inner.executor.clone();
                            body.cancel(Box::new(move || {
                                executor.spawn(move || {
                                    if let Some(inner) = weak.upgrade() {
                                        let mut guard = inner.borrow_mut();
                                        if !guard.is_ios_video_current(lifecycle, context_generation, controller_id) {
                                            return;
                                        }
                                        if video_only {
                                            guard.fail(&format!(
                                                "This browser cannot decode the Duo display's {codec} stream."
                                            ));
                                        } else {
                                            guard.fall_back_to_mjpeg();
                                        }
                                    }
                                });
                            }));
                        } else if video_only {
                            inner.fail(&format!("This browser cannot decode the Duo display's {codec} stream."));
                        } else {
                            inner.fall_back_to_mjpeg();
                        }
                    });
                    if let Some(feed) = self.video_feed.as_mut() {
                        feed.waiting_configure = true;
                    }
                    self.configure_decoder_async(config, is_current, done);
                    return;
                }
                crate::client::stream_core::AvccChunkKind::Keyframe => {
                    self.decode(true, chunk.payload, None);
                }
                crate::client::stream_core::AvccChunkKind::Delta => {
                    self.decode(false, chunk.payload, None);
                }
            }
        }
    }

    fn finish_video_feed(&mut self, retry_detail: Option<String>) {
        let Some(controller) = self.controller.take() else { return };
        controller.signal.abort();
        self.video_feed = None;
        self.close_decoder();
        self.connecting(retry_detail);
        self.schedule_retry(RetryChannel::Video, RetryAction::ReadVideo);
    }

    fn prime_helper(&mut self, session: u64) {
        self.next_prime_id += 1;
        let prime_id = self.next_prime_id;
        let signal = AbortSignal::new();
        self.prime_controller = Some(Controller { id: prime_id, signal: signal.clone() });
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        let timeout_signal = signal.clone();
        let timeout = (self.runtime.borrow_mut()).set_timeout(
            Box::new(move || {
                executor.spawn(move || {
                    let _ = &weak;
                    timeout_signal.abort();
                });
            }),
            DEVICE_STREAM_PRIME_TIMEOUT_MS,
        );
        self.prime_timeout = Some(timeout);
        let url = self.mjpeg_url();
        let callback = self.callback1(move |inner, result| {
            inner.on_prime_fetch(session, prime_id, result);
        });
        (self.runtime.borrow_mut()).fetch(&url, signal, callback);
    }

    fn finish_prime(&mut self, prime_id: u64) {
        if !self.prime_controller.as_ref().is_some_and(|prime| prime.id == prime_id) {
            return;
        }
        self.prime_body = None;
        let prime_timeout = self.prime_timeout.take();
        self.clear_timeout(prime_timeout);
        if let Some(prime) = self.prime_controller.take() {
            prime.signal.abort();
        }
    }

    fn on_prime_fetch(&mut self, session: u64, prime_id: u64, result: Result<StreamResponse, String>) {
        if self.stopped || self.generation != session {
            self.finish_prime(prime_id);
            return;
        }
        match result {
            Ok(response) => {
                if response.status == 401 || response.status == 403 {
                    self.finish_prime(prime_id);
                    self.handle_unauthorized();
                    return;
                }
                if response.body.is_some() {
                    self.prime_body = response.body;
                    let callback = self.callback1(move |inner, _: Result<Option<Vec<u8>>, String>| {
                        inner.finish_prime_and_connect(session, prime_id);
                    });
                    if let Some(body) = self.prime_body.as_mut() {
                        body.read(callback);
                    }
                } else {
                    self.finish_prime(prime_id);
                    if !self.stopped && self.generation == session {
                        self.connect_input_socket(session);
                    }
                }
            }
            Err(_) => {
                self.finish_prime(prime_id);
                if !self.stopped && self.generation == session {
                    self.connect_input_socket(session);
                }
            }
        }
    }

    fn finish_prime_and_connect(&mut self, session: u64, prime_id: u64) {
        self.finish_prime(prime_id);
        if self.stopped || self.generation != session {
            return;
        }
        self.connect_input_socket(session);
    }

    fn connect_input(&mut self) {
        if self.stopped {
            return;
        }
        let session = self.generation;
        self.prime_helper(session);
    }

    fn connect_input_socket(&mut self, session: u64) {
        if self.stopped || self.generation != session {
            return;
        }
        let url = self.ws_url(&format!("/helper/ws?device={}", self.device));
        let ws = (self.runtime.borrow_mut()).create_socket(&url);
        (ws.borrow_mut()).set_binary_type_arraybuffer();
        self.next_socket_id += 1;
        let ws_id = self.next_socket_id;
        self.socket = Some(SocketState { id: ws_id, handle: ws.clone() });
        let opened = Rc::new(Cell::new(false));
        let on_open = {
            let opened = opened.clone();
            self.repeat0(move |inner| inner.on_ios_open(ws_id, &opened))
        };
        let on_message = self.repeat1(move |inner, message| inner.on_ios_message(ws_id, message));
        let on_close = self.repeat2(move |inner, code, reason| inner.on_ios_socket_close(ws_id, code, reason));
        let on_error = {
            // The socket keeps this handler, so a strong reference would keep both for good.
            let ws = Rc::downgrade(&ws);
            let opened = opened.clone();
            self.repeat0(move |inner| inner.on_socket_error(ws_id, &ws, &opened))
        };
        {
            let mut socket = ws.borrow_mut();
            socket.set_on_open(Some(on_open));
            socket.set_on_message(Some(on_message));
            socket.set_on_close(Some(on_close));
            socket.set_on_error(Some(on_error));
        }
    }

    fn on_ios_open(&mut self, ws_id: u64, opened: &Rc<Cell<bool>>) {
        opened.set(true);
        if self.stopped || self.socket.as_ref().map(|state| state.id) != Some(ws_id) {
            return;
        }
        let packet = crate::device_stream::tagged_json(IOS_MSG_HARDWARE_KEYBOARD, &json!({ "enabled": false }));
        self.send_socket(SocketSend::Binary(packet));
        self.events.on_input_connected(true, None);
    }

    fn on_ios_message(&mut self, ws_id: u64, message: SocketMessage) {
        if self.stopped || self.socket.as_ref().map(|state| state.id) != Some(ws_id) {
            return;
        }
        let SocketMessage::Binary(bytes) = message else { return };
        let Some(&tag) = bytes.first() else { return };
        if tag != IOS_TAG_SCREEN_CONFIG && tag != IOS_TAG_CONTROL_REPLY {
            return;
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&bytes[1..]) else { return };
        if tag == IOS_TAG_CONTROL_REPLY {
            if let Some(reply) = parse_control_reply(&payload) {
                let result = if reply.ok { Ok(()) } else { Err(reply.error) };
                self.duo_receive(reply.request_id, result);
            }
            return;
        }
        let Some(config) = parse_screen_config(&payload) else { return };
        let previous = self.screen;
        self.screen = Some(config);
        self.screen_cell.set(Some(config));
        if config.hinge_pose.is_some() && config.hinge_pose != previous.and_then(|screen| screen.hinge_pose) {
            self.rotation_cursor = Some(if config.hinge_pose == Some(DuoPose::Laptop) {
                DeviceOrientationValue::LandscapeLeft
            } else {
                DeviceOrientationValue::Portrait
            });
        } else if Some(config.orientation) != previous.map(|screen| screen.orientation) {
            self.rotation_cursor = Some(config.orientation);
        }
        self.duo_panels.screen_changed(previous, config);
        self.events.on_screen(config);
        if let Some(receipt) = self.pending_orientation.take() {
            self.duo_receive(receipt, Ok(()));
        }
    }

    fn on_ios_socket_close(&mut self, ws_id: u64, code: u16, reason: String) {
        if self.socket.as_ref().map(|state| state.id) != Some(ws_id) {
            return;
        }
        self.socket = None;
        self.clear_duo_control();
        self.rotation_cursor = None;
        if self.stopped {
            return;
        }
        let detail = if !reason.is_empty() {
            reason
        } else if code == 1006 {
            "input socket refused".to_string()
        } else {
            format!("closed {code}")
        };
        self.events.on_input_connected(false, Some(&detail));
        if self.refused_grant(code) {
            self.handle_unauthorized();
            return;
        }
        self.schedule_retry(RetryChannel::Input, RetryAction::ConnectInput);
    }

    fn on_socket_error(&mut self, ws_id: u64, ws: &Weak<RefCell<dyn StreamSocket>>, opened: &Rc<Cell<bool>>) {
        if let Some(ws) = ws.upgrade() {
            (ws.borrow_mut()).set_on_error(None);
            (ws.borrow_mut()).close();
        }
        if !opened.get() {
            if self.android {
                self.on_android_socket_close(ws_id, 1006, String::new());
            } else {
                self.on_ios_socket_close(ws_id, 1006, String::new());
            }
        }
    }

    // -----------------------------------------------------------------------
    // Android serve-emu socket
    // -----------------------------------------------------------------------

    fn connect_android(&mut self) {
        if self.stopped {
            return;
        }
        let url = self.ws_url(&format!("/ws?device={}&frame-meta=1", self.device));
        let ws = (self.runtime.borrow_mut()).create_socket(&url);
        (ws.borrow_mut()).set_binary_type_arraybuffer();
        self.next_socket_id += 1;
        let ws_id = self.next_socket_id;
        self.socket = Some(SocketState { id: ws_id, handle: ws.clone() });
        let opened = Rc::new(Cell::new(false));
        let on_open = {
            let opened = opened.clone();
            self.repeat0(move |inner| inner.on_android_open(ws_id, &opened))
        };
        let on_message = self.repeat1(move |inner, message| inner.on_android_message(ws_id, message));
        let on_close = self.repeat2(move |inner, code, reason| inner.on_android_socket_close(ws_id, code, reason));
        let on_error = {
            // The socket keeps this handler, so a strong reference would keep both for good.
            let ws = Rc::downgrade(&ws);
            let opened = opened.clone();
            self.repeat0(move |inner| inner.on_socket_error(ws_id, &ws, &opened))
        };
        {
            let mut socket = ws.borrow_mut();
            socket.set_on_open(Some(on_open));
            socket.set_on_message(Some(on_message));
            socket.set_on_close(Some(on_close));
            socket.set_on_error(Some(on_error));
        }
    }

    fn on_android_open(&mut self, ws_id: u64, opened: &Rc<Cell<bool>>) {
        opened.set(true);
        if self.stopped || self.socket.as_ref().map(|state| state.id) != Some(ws_id) {
            return;
        }
        self.connecting(None);
        self.events.on_input_connected(true, None);
    }

    fn on_android_message(&mut self, ws_id: u64, message: SocketMessage) {
        if self.stopped || self.socket.as_ref().map(|state| state.id) != Some(ws_id) {
            return;
        }
        match message {
            SocketMessage::Text(text) => {
                if is_video_session_message(&text) {
                    self.close_decoder();
                    self.configuring = false;
                    self.connecting(None);
                    self.request_keyframe();
                }
            }
            SocketMessage::Binary(bytes) => {
                let (data, is_key_hint, timestamp) = {
                    let packet: SemuPacket<'_> = parse_semu_packet(&bytes);
                    (packet.data.to_vec(), packet.is_key, packet.timestamp)
                };
                let unconfigured = !self.decoder_configured();
                let needs_scan = is_key_hint.is_none() || (is_key_hint == Some(true) && unconfigured);
                let (scanned_is_key, sps) = if needs_scan {
                    let scanned = scan_access_unit(&data);
                    (Some(scanned.is_key), scanned.sps.map(<[u8]>::to_vec))
                } else {
                    (None, None)
                };
                let is_key = is_key_hint.or(scanned_is_key).unwrap_or(false);
                if let Some(sps) = sps
                    && unconfigured
                {
                    if self.configuring {
                        return;
                    }
                    self.configuring = true;
                    let epoch = self.decoder_epoch;
                    let codec = avc_codec_string(&sps);
                    let config = VideoDecoderConfig { codec, description: None, optimize_for_latency: true };
                    let is_current = Box::new(move |inner: &ClientInner| inner.is_android_socket_current(ws_id));
                    let done: ConfigureDone = Box::new(move |inner, configured| {
                        if !inner.is_android_socket_current(ws_id) || epoch != inner.decoder_epoch {
                            return;
                        }
                        inner.configuring = false;
                        inner.awaiting_keyframe = true;
                        if configured {
                            inner.request_keyframe();
                        }
                    });
                    self.configure_decoder_async(config, is_current, done);
                    return;
                }
                if unconfigured {
                    if !is_key {
                        self.request_keyframe();
                    }
                    return;
                }
                self.decode(is_key, data, timestamp);
            }
        }
    }

    fn on_android_socket_close(&mut self, ws_id: u64, code: u16, reason: String) {
        if self.socket.as_ref().map(|state| state.id) != Some(ws_id) {
            return;
        }
        self.socket = None;
        self.close_decoder();
        if self.stopped {
            return;
        }
        let detail = if !reason.is_empty() { reason.clone() } else { format!("closed {code}") };
        self.events.on_input_connected(false, Some(&detail));
        if self.refused_grant(code) {
            self.handle_unauthorized();
            return;
        }
        self.configuring = false;
        self.connecting(if reason.is_empty() { None } else { Some(reason) });
        self.schedule_retry(RetryChannel::Input, RetryAction::ConnectAndroid);
    }

    // -----------------------------------------------------------------------
    // Duo control
    // -----------------------------------------------------------------------

    fn emit_duo_state(&mut self) {
        let state = self.duo_control.state().clone();
        if !state.pending {
            self.pending_orientation = None;
        }
        self.events.on_duo_control(&state);
    }

    fn sync_duo_timer(&mut self) {
        let deadline = self.duo_control.deadline();
        if self.duo_timer_deadline == deadline && (deadline.is_none() || self.duo_timer.is_some()) {
            return;
        }
        if let Some(timer) = self.duo_timer.take() {
            self.clear_timeout(Some(timer));
        }
        self.duo_timer_deadline = None;
        let Some(deadline) = deadline else { return };
        let now = self.now_ms();
        let delay = u64::try_from((deadline - now).max(0)).unwrap_or(DUO_CONTROL_TIMEOUT_MS as u64);
        let timer = self.schedule_timeout(delay, |inner| {
            inner.duo_timer = None;
            inner.duo_timer_deadline = None;
            let now = inner.now_ms();
            inner.duo_control_poll(now);
        });
        self.duo_timer = Some(timer);
        self.duo_timer_deadline = Some(deadline);
    }

    fn duo_control_poll(&mut self, now_ms: i64) {
        self.duo_control.poll(now_ms);
        self.emit_duo_state();
        self.sync_duo_timer();
    }

    fn duo_send_request(inner: &mut ClientInner, request: &DuoRequest) -> bool {
        if inner.stopped {
            return false;
        }
        let Some(socket) = inner.socket.as_ref().map(|state| state.handle.clone()) else { return false };
        if (socket.borrow()).ready_state() != SOCKET_OPEN {
            return false;
        }
        let Some(screen) = inner.screen else { return false };
        if !screen.supports_hinge_angle() {
            return false;
        }
        if matches!(request.command, DuoCommand::Physical(_)) && !screen.supports_physical_orientation() {
            return false;
        }
        inner.pending_orientation = None;
        match request.command {
            DuoCommand::Orientation(orientation) => {
                // The helper serializes orientation with hinge commands and answers with a new screen config.
                inner.pending_orientation = Some(request.request_id);
                inner.rotation_cursor = Some(orientation);
                let packet = crate::device_stream::tagged_json(
                    IOS_MSG_ORIENTATION,
                    &json!({ "orientation": orientation_str(orientation) }),
                );
                (socket.borrow_mut()).send(SocketSend::Binary(packet));
            }
            command => {
                let packet = crate::device_stream::tagged_json(
                    IOS_MSG_DUO_CONTROL,
                    &json!({ "requestId": request.request_id, "command": duo_command_json(command) }),
                );
                (socket.borrow_mut()).send(SocketSend::Binary(packet));
            }
        }
        true
    }

    fn duo_enqueue(&mut self, command: DuoCommand) {
        let now = self.now_ms();
        let mut control = std::mem::take(&mut self.duo_control);
        let mut send = |request: &DuoRequest| Self::duo_send_request(self, request);
        control.enqueue(command, now, &mut send);
        self.duo_control = control;
        self.emit_duo_state();
        self.sync_duo_timer();
    }

    fn duo_receive(&mut self, request_id: u64, reply: Result<(), Option<String>>) {
        let now = self.now_ms();
        let mut control = std::mem::take(&mut self.duo_control);
        let mut send = |request: &DuoRequest| Self::duo_send_request(self, request);
        control.receive(request_id, reply, now, &mut send);
        self.duo_control = control;
        self.emit_duo_state();
        self.sync_duo_timer();
    }

    fn clear_duo_control(&mut self) {
        let mut control = std::mem::take(&mut self.duo_control);
        let mut send = |request: &DuoRequest| Self::duo_send_request(self, request);
        control.clear(None);
        let _ = &mut send;
        self.duo_control = control;
        let timer = self.duo_timer.take();
        self.clear_timeout(timer);
        self.duo_timer_deadline = None;
        self.emit_duo_state();
    }

    // -----------------------------------------------------------------------
    // MJPEG
    // -----------------------------------------------------------------------

    fn release_mjpeg_image(&mut self) {
        if let Some(release) = self.release_image.take() {
            release();
        }
    }

    fn observe_mjpeg_image(&mut self) {
        self.release_mjpeg_image();
        let Some(image) = self.mjpeg_image.clone() else { return };
        if self.stopped || !self.mjpeg {
            return;
        }
        let observer = Rc::new(MjpegObserver {
            client: self.self_weak.clone(),
            executor: self.executor.clone(),
            runtime: self.runtime.clone(),
            image: image.clone(),
            timer: RefCell::new(None),
            released: Cell::new(false),
            load_listener: RefCell::new(None),
            error_listener: RefCell::new(None),
        });
        let load: Rc<dyn Fn()> = {
            let observer = observer.clone();
            Rc::new(move || observer.check())
        };
        let error: Rc<dyn Fn()> = {
            let observer = observer.clone();
            Rc::new(move || observer.error())
        };
        image.add_listener(MjpegImageEvent::Load, load.clone());
        image.add_listener(MjpegImageEvent::Error, error.clone());
        *observer.load_listener.borrow_mut() = Some(load);
        *observer.error_listener.borrow_mut() = Some(error);
        let release_observer = observer.clone();
        self.release_image = Some(Rc::new(move || release_observer.release()));
        image.set_src(&self.mjpeg_url());
        observer.check();
    }

    fn set_mjpeg_image(&mut self, image: Option<Rc<dyn MjpegImage>>) {
        let same = match (&self.mjpeg_image, &image) {
            (Some(current), Some(next)) => Rc::ptr_eq(current, next),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.release_mjpeg_image();
        self.mjpeg_image = image;
        self.observe_mjpeg_image();
    }

    // -----------------------------------------------------------------------
    // Lifecycle and input
    // -----------------------------------------------------------------------

    fn pause_primary_video(&mut self) {
        self.video_generation += 1;
        if let Some(controller) = self.controller.take() {
            controller.signal.abort();
        }
        self.close_decoder();
        let retry = self.retry_video_timer.take();
        self.clear_timeout(retry);
    }

    fn resume_primary_video(&mut self) {
        if self.stopped || !self.use_webcodecs || self.mjpeg {
            return;
        }
        let Some(grants) = self.target.grants.clone() else {
            self.read_video();
            return;
        };
        // The 3D view may have held display feeds longer than the original grant lives.
        let paused = self.video_generation;
        let weak = self.self_weak.clone();
        let executor = self.executor.clone();
        grants.get(Box::new(move |result| {
            executor.spawn(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut guard = inner.borrow_mut();
                    if guard.stopped || guard.video_generation != paused {
                        return;
                    }
                    if let Ok(fresh) = result {
                        guard.grant = fresh;
                    }
                    guard.read_video();
                }
            });
        }));
    }

    fn start(&mut self) {
        if !self.stopped {
            return;
        }
        self.stopped = false;
        self.generation += 1;
        self.configuring = false;
        self.can_attach_cell.set(!self.android && !self.target.video_only);
        self.connecting(None);
        if self.android {
            if self.use_webcodecs {
                self.connect_android();
            } else {
                self.fail("This Mac cannot decode the emulator stream (WebCodecs is unavailable).");
            }
            return;
        }
        if !self.target.video_only {
            self.connect_input();
        }
        if self.use_webcodecs {
            self.read_video();
        } else {
            self.fall_back_to_mjpeg();
        }
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.can_attach_cell.set(false);
        self.generation += 1;
        self.video_generation += 1;
        self.mjpeg = false;
        self.clear_frame_timer();
        let read_timer = self.video_read_timer.take();
        self.clear_timeout(read_timer);
        self.release_mjpeg_image();
        self.release_image = None;
        self.mjpeg_image = None;
        let retry_video = self.retry_video_timer.take();
        self.clear_timeout(retry_video);
        let retry_input = self.retry_input_timer.take();
        self.clear_timeout(retry_input);
        let prime_timeout = self.prime_timeout.take();
        self.clear_timeout(prime_timeout);
        if let Some(prime) = self.prime_controller.take() {
            prime.signal.abort();
        }
        self.prime_body = None;
        if let Some(controller) = self.controller.take() {
            controller.signal.abort();
        }
        self.video_feed = None;
        let discarded = self.socket.take();
        if let Some(discarded) = discarded {
            (discarded.handle.borrow_mut()).set_on_error(None);
            (discarded.handle.borrow_mut()).close();
        }
        self.clear_duo_control();
        self.rotation_cursor = None;
        self.duo_panels.stop();
        self.close_decoder();
    }

    fn raw_point(&self, x: f64, y: f64) -> (f64, f64) {
        let Some(screen) = self.screen else { return (x, y) };
        if screen.width > screen.height {
            return (x, y);
        }
        match screen.orientation {
            DeviceOrientationValue::LandscapeLeft => (y, 1.0 - x),
            DeviceOrientationValue::LandscapeRight => (1.0 - y, x),
            DeviceOrientationValue::PortraitUpsideDown => (1.0 - x, 1.0 - y),
            DeviceOrientationValue::Portrait => (x, y),
        }
    }

    fn send_touch(&mut self, phase: &str, x: f64, y: f64) {
        if self.android {
            let action = match phase {
                "begin" => "down",
                "move" => "move",
                _ => "up",
            };
            self.send_socket(SocketSend::Text(
                json!({ "type": "touch", "action": action, "x": x, "y": y }).to_string(),
            ));
            return;
        }
        let (rx, ry) = self.raw_point(x, y);
        self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
            IOS_MSG_TOUCH,
            &json!({ "type": phase, "x": rx, "y": ry }),
        )));
    }

    fn send_multi_touch(&mut self, phase: &str, first: (f64, f64), second: (f64, f64)) {
        if self.android {
            let phase_value = match phase {
                "begin" => MultiTouchPhase::Begin,
                "move" => MultiTouchPhase::Move,
                _ => MultiTouchPhase::End,
            };
            for message in android_multi_touch_messages(phase_value, [first, second]) {
                self.send_socket(SocketSend::Text(message));
            }
            return;
        }
        let a = self.raw_point(first.0, first.1);
        let b = self.raw_point(second.0, second.1);
        self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
            IOS_MSG_MULTI_TOUCH,
            &json!({ "type": phase, "x1": a.0, "y1": a.1, "x2": b.0, "y2": b.1 }),
        )));
    }

    fn send_key(&mut self, code: &str, phase: &str, detail: Option<&DeviceKeyDetail>) {
        if self.android {
            let message = detail.and_then(|detail| android_key_message_for(detail, phase));
            if let Some(message) = message {
                self.send_socket(SocketSend::Text(message));
            }
            return;
        }
        if let Some(usage) = hid_usage_for_code(code) {
            self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
                IOS_MSG_KEY,
                &json!({ "type": phase, "usage": usage }),
            )));
        }
    }

    fn send_scroll(&mut self, x: f64, y: f64, delta_x: f64, delta_y: f64) {
        if self.android || ![x, y, delta_x, delta_y].into_iter().all(f64::is_finite) {
            return;
        }
        self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
            BOT_COMPUTER_VIEWER_SCROLL_TAG,
            &json!({ "x": x, "y": y, "dx": delta_x, "dy": delta_y }),
        )));
    }

    fn press_button(&mut self, button: &str) {
        if self.android {
            let kind = match button {
                "appSwitcher" => "recents",
                "lock" => "power",
                other => other,
            };
            if matches!(kind, "home" | "back" | "recents" | "power") {
                self.send_socket(SocketSend::Text(json!({ "type": kind }).to_string()));
            }
            return;
        }
        if !matches!(button, "home" | "lock" | "appSwitcher") {
            return;
        }
        let name = if button == "appSwitcher" { "app_switcher" } else { button };
        self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
            IOS_MSG_BUTTON,
            &json!({ "button": name }),
        )));
    }

    fn rotate(&mut self) {
        if self.android {
            return;
        }
        let orientations = [
            DeviceOrientationValue::Portrait,
            DeviceOrientationValue::LandscapeLeft,
            DeviceOrientationValue::PortraitUpsideDown,
            DeviceOrientationValue::LandscapeRight,
        ];
        let supports_hinge = self.screen.is_some_and(|screen| screen.supports_hinge_angle());
        let current = if supports_hinge {
            self.rotation_cursor
                .or(self.screen.map(|screen| screen.orientation))
                .unwrap_or(DeviceOrientationValue::Portrait)
        } else {
            self.screen.map(|screen| screen.orientation).unwrap_or(DeviceOrientationValue::Portrait)
        };
        let index = orientations.iter().position(|orientation| *orientation == current).unwrap_or(0);
        let next = orientations[(index + 1) % orientations.len()];
        if supports_hinge {
            self.rotation_cursor = Some(next);
            self.duo_enqueue(DuoCommand::Orientation(next));
        } else {
            self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
                IOS_MSG_ORIENTATION,
                &json!({ "orientation": orientation_str(next) }),
            )));
        }
    }

    fn set_orientation(&mut self, orientation: DeviceOrientationValue) {
        if self.android {
            return;
        }
        self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
            IOS_MSG_ORIENTATION,
            &json!({ "orientation": orientation_str(orientation) }),
        )));
    }

    fn control_duo(&mut self, command: DuoCommand) {
        if self.screen.is_some_and(|screen| screen.supports_hinge_angle()) {
            self.duo_enqueue(command);
        }
    }

    fn send_raw_touch(&mut self, phase: &str, x: f64, y: f64) {
        if self.android {
            return;
        }
        self.send_socket(SocketSend::Binary(crate::device_stream::tagged_json(
            IOS_MSG_TOUCH,
            &json!({ "type": phase, "x": x, "y": y }),
        )));
    }
}
