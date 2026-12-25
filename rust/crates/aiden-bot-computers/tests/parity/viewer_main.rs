//! port-of: main/services/bot-computers/viewer-main.test.ts
//! Parity tests for the viewer coordinator: grants, proxy, sessions and shared computers.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::control::BotComputerControlRegistry;
use aiden_bot_computers::rfb_screen::{BotComputerLiveScreen, LiveFrame, LiveScreenUpdate};
use aiden_bot_computers::sessions::{BotComputerScreenFactory, BotComputerSessionsRegistry, SessionsHostPort};
use aiden_bot_computers::shared::{
    BOT_COMPUTER_VIEWER_HOST_ID, BotComputerController, BotComputerRunState, BotComputerStatus,
};
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerScreen,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerVncEndpoint, CaptureOptions, KeyEvent, PointerEvent,
};
use aiden_bot_computers::viewer_main::{
    BotComputerViewer, BotComputerViewerDependencies, ViewerHostPort, ViewerSessionsPort,
};
use async_trait::async_trait;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

const BOT: &str = "bot-ada";
const VM: &str = "aiden-bot-0123456789abcdef";

struct AdaName;
#[async_trait]
impl aiden_bot_computers::host::BotNameProvider for AdaName {
    async fn bot_name(&self, _bot_id: &str) -> Result<String, String> {
        Ok("Ada".to_owned())
    }
}

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        if Instant::now() > deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

struct FakeLiveScreen {
    weak: Weak<FakeLiveScreen>,
    width: AtomicU16,
    height: AtomicU16,
    version: AtomicU64,
    watchers: Mutex<Vec<Arc<dyn Fn(LiveScreenUpdate) + Send + Sync>>>,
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
            closed: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl BotComputerScreen for FakeLiveScreen {
    async fn capture(&self, _options: CaptureOptions) -> Result<BotComputerCapture, String> {
        Ok(BotComputerCapture {
            image: b"JPEG".to_vec(),
            mime_type: "image/jpeg".to_owned(),
            width: u32::from(self.width.load(Ordering::SeqCst)),
            height: u32::from(self.height.load(Ordering::SeqCst)),
            framebuffer_width: u32::from(self.width.load(Ordering::SeqCst)),
            framebuffer_height: u32::from(self.height.load(Ordering::SeqCst)),
        })
    }
    async fn pointer(&self, _event: PointerEvent) -> Result<(), String> {
        Ok(())
    }
    async fn key(&self, _event: KeyEvent) -> Result<(), String> {
        Ok(())
    }
    async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn live_handle(&self) -> Option<Arc<dyn BotComputerLiveScreen>> {
        self.weak.upgrade().map(|screen| screen as Arc<dyn BotComputerLiveScreen>)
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
        if let Some(screen) = self.weak.upgrade() {
            screen.watchers.lock().unwrap().push(listener);
        }
        Box::new(|| {})
    }
    async fn jpeg(&self, _quality: u8, _max_width: u32) -> Result<LiveFrame, String> {
        Ok(LiveFrame {
            image: b"JPEG".to_vec(),
            width: u32::from(self.width.load(Ordering::SeqCst)),
            height: u32::from(self.height.load(Ordering::SeqCst)),
            version: self.version.load(Ordering::SeqCst),
        })
    }
    fn on_disconnect_live(&self, _listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

struct FakeScreenFactory {
    opens: Arc<AtomicUsize>,
}

#[async_trait]
impl BotComputerScreenFactory for FakeScreenFactory {
    async fn open(
        &self,
        _connection: &BotComputerConnection,
        _cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        Ok(FakeLiveScreen::new(32, 24) as Arc<dyn BotComputerScreen>)
    }
}

struct Setup {
    viewer: Arc<BotComputerViewer>,
    state: Arc<Mutex<Option<BotComputerStatus>>>,
    starts: Arc<Mutex<Vec<BotComputerStartReason>>>,
    touches: Arc<Mutex<Vec<String>>>,
    screens: Arc<Mutex<Vec<String>>>,
    listeners: Arc<Mutex<Vec<Arc<dyn Fn(Option<&str>) + Send + Sync>>>>,
}

impl Setup {
    fn emit(&self, bot_id: Option<&str>) {
        let listeners = self.listeners.lock().unwrap().clone();
        for listener in listeners {
            listener(bot_id);
        }
    }
}

struct FakeHost {
    state: Arc<Mutex<Option<BotComputerStatus>>>,
    starts: Arc<Mutex<Vec<BotComputerStartReason>>>,
    touches: Arc<Mutex<Vec<String>>>,
    listeners: Arc<Mutex<Vec<Arc<dyn Fn(Option<&str>) + Send + Sync>>>>,
    connection: Arc<Mutex<BotComputerConnection>>,
    screen_gate: Arc<AtomicBool>,
    screens: Arc<Mutex<Vec<String>>>,
}

impl FakeHost {
    fn computer_status(&self) -> Option<BotComputerStatus> {
        let state = self.state.lock().unwrap();
        state.as_ref().map(|status| status.clone())
    }
}

#[async_trait]
impl ViewerHostPort for FakeHost {
    async fn computer(&self, _bot_id: &str) -> Option<BotComputerStatus> {
        self.computer_status()
    }
    async fn ensure_running(
        &self,
        _bot_id: &str,
        reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.starts.lock().unwrap().push(reason);
        let mut state = self.state.lock().unwrap();
        if let Some(computer) = state.as_mut() {
            computer.state = BotComputerRunState::Running;
        }
        Ok(self.connection.lock().unwrap().clone())
    }
    fn touch(&self, bot_id: &str) {
        self.touches.lock().unwrap().push(bot_id.to_owned());
    }
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.listeners.lock().unwrap().push(listener);
        Box::new(|| {})
    }
}

#[async_trait]
impl ViewerSessionsPort for FakeHost {
    async fn running_screen(
        &self,
        _bot_id: &str,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        let running = self.state.lock().unwrap().as_ref().is_some_and(|c| c.state == BotComputerRunState::Running);
        if !running || !self.screen_gate.load(Ordering::SeqCst) {
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The computer isn't running."));
        }
        self.screens.lock().unwrap().push("viewer".to_owned());
        Ok(FakeLiveScreen::new(32, 24) as Arc<dyn BotComputerScreen>)
    }
}

#[async_trait]
impl SessionsHostPort for FakeHost {
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        ViewerHostPort::ensure_running(self, bot_id, reason, cancel).await
    }
    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        let state = self.state.lock().unwrap();
        if state.as_ref().is_some_and(|c| c.state == BotComputerRunState::Running) {
            Some(self.connection.lock().unwrap().clone())
        } else {
            None
        }
    }
    async fn computer(&self, _bot_id: &str) -> Option<BotComputerStatus> {
        self.computer_status()
    }
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) {
        self.listeners.lock().unwrap().push(listener);
    }
}

fn setup() -> Setup {
    let state = Arc::new(Mutex::new(Some(BotComputerStatus {
        bot_id: BOT.to_owned(),
        vm_name: VM.to_owned(),
        computer_id: VM.to_owned(),
        computer_name: "Ada's computer".to_owned(),
        shared: false,
        state: BotComputerRunState::Stopped,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    })));
    let starts = Arc::new(Mutex::new(Vec::new()));
    let touches = Arc::new(Mutex::new(Vec::new()));
    let screens = Arc::new(Mutex::new(Vec::new()));
    let listeners = Arc::new(Mutex::new(Vec::new()));
    let connection = Arc::new(Mutex::new(BotComputerConnection {
        vm_name: VM.to_owned(),
        ip: "192.168.64.5".to_owned(),
        vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port: 5900, password: "run-pass-1".to_owned() },
        ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
    }));
    let host = Arc::new(FakeHost {
        state: Arc::clone(&state),
        starts: Arc::clone(&starts),
        touches: Arc::clone(&touches),
        listeners: Arc::clone(&listeners),
        connection: Arc::clone(&connection),
        screen_gate: Arc::new(AtomicBool::new(true)),
        screens: Arc::clone(&screens),
    });
    let viewer = Arc::new(BotComputerViewer::new(BotComputerViewerDependencies {
        host: host.clone(),
        sessions: host,
        control: Arc::new(BotComputerControlRegistry::new()),
        bot_name: Some(Arc::new(AdaName)),
        allowed_origins: vec!["file://".to_owned()],
        log: None,
    }));
    let _ = &connection;
    Setup { viewer, state, starts, touches, screens, listeners }
}

fn stream_url(grant: &aiden_bot_computers::shared::BotComputerViewerGrant) -> String {
    format!(
        "{}/vendor/serve-sim/helper/{}/stream.mjpeg?t={}&host={BOT_COMPUTER_VIEWER_HOST_ID}",
        grant.grant.origin, grant.device_id, grant.grant.token
    )
}

async fn http_get(url: &str) -> (u16, Vec<u8>, TcpStream) {
    let rest = url.strip_prefix("http://").unwrap();
    let slash = rest.find('/').unwrap();
    let addr = &rest[..slash];
    let path = &rest[slash..];
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: file://\r\nConnection: close\r\n\r\n");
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
    let status: u16 = head.lines().next().and_then(|l| l.split(' ').nth(1)).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = if end + 4 <= buf.len() { buf[end + 4..].to_vec() } else { Vec::new() };
    (status, body, stream)
}

async fn http_status(url: &str) -> u16 {
    let rest = url.strip_prefix("http://").unwrap();
    let slash = rest.find('/').unwrap();
    let addr = &rest[..slash];
    let path = &rest[slash..];
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: file://\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
    let _ = stream.shutdown().await;
    head.lines().next().and_then(|l| l.split(' ').nth(1)).and_then(|c| c.parse().ok()).unwrap_or(0)
}

async fn stream_has_frame(mut stream: TcpStream, mut initial: Vec<u8>) -> (Vec<u8>, TcpStream) {
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(5);
    while !String::from_utf8_lossy(&initial).contains("--frame\r\nContent-Type: image/jpeg")
        && Instant::now() < deadline
    {
        let n = tokio::time::timeout(Duration::from_millis(200), stream.read(&mut chunk))
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or(0);
        if n == 0 {
            break;
        }
        initial.extend_from_slice(&chunk[..n]);
    }
    (initial, stream)
}

/// ts: opening the tab starts the computer as a viewer, and its grant streams the screen through the proxy
#[tokio::test]
async fn opening_the_tab_starts_the_computer_as_a_viewer_and_its_grant_streams_the_screen_through_the_proxy() {
    let context = setup();
    let lent = context.viewer.grant(BOT, true, None).await.unwrap();
    assert_eq!(*context.starts.lock().unwrap(), vec![BotComputerStartReason::Viewer]);
    assert_eq!(lent.host_id, BOT_COMPUTER_VIEWER_HOST_ID);
    assert_eq!(lent.device_id, VM);
    assert!(lent.grant.origin.starts_with("http://127.0.0.1:"));
    let (status, body, stream) = http_get(&stream_url(&lent)).await;
    assert_eq!(status, 200);
    let (body, mut stream) = stream_has_frame(stream, body).await;
    assert!(String::from_utf8_lossy(&body).contains("--frame\r\nContent-Type: image/jpeg"));
    assert!(context.screens.lock().unwrap().iter().all(|reason| reason == "viewer"));
    assert_eq!(context.viewer.viewers(BOT), 1);
    let _ = stream.shutdown().await;
    wait_until("viewers to reach zero", || context.viewer.viewers(BOT) == 0).await;
    context.viewer.close().await;
}

/// ts: a tab restored at launch never starts a stopped computer
#[tokio::test]
async fn a_tab_restored_at_launch_never_starts_a_stopped_computer() {
    let context = setup();
    let err = context.viewer.grant(BOT, false, None).await.unwrap_err();
    assert!(
        err.message.contains("Ada's computer isn't running")
            || err.message.contains("The Bot's computer isn't running"),
        "message: {}",
        err.message
    );
    assert!(context.starts.lock().unwrap().is_empty());
    context.viewer.close().await;
}

/// ts: when the computer stops, its viewers end and the hub refuses to show it again without starting it
#[tokio::test]
async fn when_the_computer_stops_its_viewers_end_and_the_hub_refuses_to_show_it_again_without_starting_it() {
    let context = setup();
    let lent = context.viewer.grant(BOT, true, None).await.unwrap();
    let (status, body, _stream) = http_get(&stream_url(&lent)).await;
    assert_eq!(status, 200);
    let _ = body;
    wait_until("one viewer", || context.viewer.viewers(BOT) == 1).await;
    context.state.lock().unwrap().as_mut().unwrap().state = BotComputerRunState::Stopped;
    context.emit(Some(BOT));
    wait_until("viewers to end", || context.viewer.viewers(BOT) == 0).await;
    // The old grant still passes the proxy, but the hub never boots the VM for it.
    let again = http_status(&stream_url(&lent)).await;
    assert_eq!(again, 503);
    assert_eq!(*context.starts.lock().unwrap(), vec![BotComputerStartReason::Viewer]);
    context.viewer.close().await;
}

/// ts: a computer that was removed gets no grant, and its VM is no longer served
#[tokio::test]
async fn a_computer_that_was_removed_gets_no_grant_and_its_vm_is_no_longer_served() {
    let context = setup();
    let lent = context.viewer.grant(BOT, true, None).await.unwrap();
    *context.state.lock().unwrap() = None;
    context.emit(Some(BOT));
    tokio::time::sleep(Duration::from_millis(30)).await;
    let err = context.viewer.grant(BOT, true, None).await.unwrap_err();
    assert!(err.message.contains("computer has been removed"), "message: {}", err.message);
    let status = http_status(&stream_url(&lent)).await;
    assert_eq!(status, 404);
    context.viewer.close().await;
}

/// ts: closing the viewer stops its proxy, and later grants are refused
#[tokio::test]
async fn closing_the_viewer_stops_its_proxy_and_later_grants_are_refused() {
    let context = setup();
    let lent = context.viewer.grant(BOT, true, None).await.unwrap();
    context.viewer.close().await;
    let addr = lent.grant.origin.strip_prefix("http://").unwrap().to_owned();
    assert!(TcpStream::connect(&addr).await.is_err());
    let err = context.viewer.grant(BOT, true, None).await.unwrap_err();
    assert!(err.message.contains("quitting"), "message: {}", err.message);
    let _ = &context.touches;
}

/// ts: as main wires them, the Bot's screen and the viewer share one VNC connection per run, and a new run opens a new one
#[tokio::test]
async fn as_main_wires_them_the_bots_screen_and_the_viewer_share_one_vnc_connection_per_run_and_a_new_run_opens_a_new_one()
 {
    // Sessions and viewer over one fake host/factory: one screen open per run, reused by both.
    let state = Arc::new(Mutex::new(Some(BotComputerStatus {
        bot_id: BOT.to_owned(),
        vm_name: VM.to_owned(),
        computer_id: VM.to_owned(),
        computer_name: "Ada's computer".to_owned(),
        shared: false,
        state: BotComputerRunState::Stopped,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    })));
    let listeners: Arc<Mutex<Vec<Arc<dyn Fn(Option<&str>) + Send + Sync>>>> = Arc::new(Mutex::new(Vec::new()));
    let connection = Arc::new(Mutex::new(BotComputerConnection {
        vm_name: VM.to_owned(),
        ip: "192.168.64.5".to_owned(),
        vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port: 5900, password: "run-pass-1".to_owned() },
        ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
    }));
    let host = Arc::new(FakeHost {
        state: Arc::clone(&state),
        starts: Arc::new(Mutex::new(Vec::new())),
        touches: Arc::new(Mutex::new(Vec::new())),
        listeners: Arc::clone(&listeners),
        connection: Arc::clone(&connection),
        screen_gate: Arc::new(AtomicBool::new(true)),
        screens: Arc::new(Mutex::new(Vec::new())),
    });
    let opens = Arc::new(AtomicUsize::new(0));
    let control = BotComputerControlRegistry::new();
    let sessions = BotComputerSessionsRegistry::new(host.clone(), control.clone(), None, None);
    sessions.set_screen_factory(Arc::new(FakeScreenFactory { opens: Arc::clone(&opens) }));
    let viewer = Arc::new(BotComputerViewer::new(BotComputerViewerDependencies {
        host: host.clone(),
        sessions: Arc::new(sessions.clone()),
        control: Arc::new(control),
        bot_name: Some(Arc::new(AdaName)),
        allowed_origins: vec!["file://".to_owned()],
        log: None,
    }));
    let lent = viewer.grant(BOT, true, None).await.unwrap();
    let (status, body, _stream) = http_get(&stream_url(&lent)).await;
    assert_eq!(status, 200);
    let _ = body;
    let bot_screen = sessions.screen(BOT, None, BotComputerStartReason::Tool).await.unwrap();
    let shot = bot_screen
        .capture(CaptureOptions {
            format: aiden_bot_computers::types::CaptureFormat::Jpeg,
            max_width: 32,
            quality: None,
        })
        .await
        .unwrap();
    assert_eq!([shot.framebuffer_width, shot.framebuffer_height], [32, 24]);
    assert_eq!(opens.load(Ordering::SeqCst), 1, "one VNC connection for the Bot and the viewer");

    // The run ends: its screen closes, and the viewer's stream with it.
    state.lock().unwrap().as_mut().unwrap().state = BotComputerRunState::Stopped;
    let listeners_now = listeners.lock().unwrap().clone();
    for listener in listeners_now {
        listener(Some(BOT));
    }
    wait_until("viewers ended", || viewer.viewers(BOT) == 0).await;
    wait_until("screen closed", || bot_screen.live_handle().is_none_or(|live| live.closed())).await;

    // The next run has a new port and password; both sides move to it together.
    connection.lock().unwrap().vnc.port = 5901;
    connection.lock().unwrap().vnc.password = "run-pass-2".to_owned();
    let next = viewer.grant(BOT, true, None).await.unwrap();
    let (status, _, _) = http_get(&stream_url(&next)).await;
    assert_eq!(status, 200);
    let next_screen = sessions.screen(BOT, None, BotComputerStartReason::Tool).await.unwrap();
    let _ = next_screen
        .capture(CaptureOptions {
            format: aiden_bot_computers::types::CaptureFormat::Jpeg,
            max_width: 32,
            quality: None,
        })
        .await
        .unwrap();
    assert_eq!(opens.load(Ordering::SeqCst), 2, "a new run opens a new connection");
    viewer.close().await;
}

/// ts: a computer that stopped after a status read said it was running is never started again for the viewer
#[tokio::test]
async fn a_computer_that_stopped_after_a_status_read_said_it_was_running_is_never_started_again_for_the_viewer() {
    let state = Arc::new(Mutex::new(Some(BotComputerStatus {
        bot_id: BOT.to_owned(),
        vm_name: VM.to_owned(),
        computer_id: VM.to_owned(),
        computer_name: "Ada's computer".to_owned(),
        shared: false,
        state: BotComputerRunState::Running,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    })));
    let starts = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(FakeHost {
        state,
        starts: Arc::clone(&starts),
        touches: Arc::new(Mutex::new(Vec::new())),
        listeners: Arc::new(Mutex::new(Vec::new())),
        connection: Arc::new(Mutex::new(BotComputerConnection {
            vm_name: VM.to_owned(),
            ip: "192.168.64.5".to_owned(),
            vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port: 5900, password: "run-pass-1".to_owned() },
            ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
        })),
        screen_gate: Arc::new(AtomicBool::new(false)),
        screens: Arc::new(Mutex::new(Vec::new())),
    });
    let viewer = Arc::new(BotComputerViewer::new(BotComputerViewerDependencies {
        host: host.clone(),
        sessions: host,
        control: Arc::new(BotComputerControlRegistry::new()),
        bot_name: Some(Arc::new(AdaName)),
        allowed_origins: vec!["file://".to_owned()],
        log: None,
    }));
    let lent = viewer.grant(BOT, false, None).await.unwrap();
    let status = http_status(&stream_url(&lent)).await;
    assert_eq!(status, 503, "the stopped computer isn't shown");
    assert!(starts.lock().unwrap().is_empty(), "and the viewer never boots it");
    viewer.close().await;
}

const SHARED_VM: &str = "aiden-vm-shared";

fn shared_computer(bot_id: &str) -> BotComputerStatus {
    BotComputerStatus {
        bot_id: bot_id.to_owned(),
        vm_name: SHARED_VM.to_owned(),
        computer_id: "shared".to_owned(),
        computer_name: "Shared computer".to_owned(),
        shared: true,
        state: BotComputerRunState::Running,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    }
}

/// Several Bots on one running computer, which has one screen.
struct SharedHost {
    assigned: Arc<Mutex<BTreeSet<String>>>,
    listeners: Mutex<Vec<Arc<dyn Fn(Option<&str>) + Send + Sync>>>,
    screen: Arc<FakeLiveScreen>,
}

#[async_trait]
impl ViewerHostPort for SharedHost {
    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        self.assigned.lock().unwrap().contains(bot_id).then(|| shared_computer(bot_id))
    }
    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        unreachable!("nobody asked to start it");
    }
    fn touch(&self, _bot_id: &str) {}
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.listeners.lock().unwrap().push(listener);
        Box::new(|| {})
    }
}

#[async_trait]
impl ViewerSessionsPort for SharedHost {
    async fn running_screen(
        &self,
        _bot_id: &str,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        Ok(Arc::clone(&self.screen) as Arc<dyn BotComputerScreen>)
    }
}

struct TwoNames;
#[async_trait]
impl aiden_bot_computers::host::BotNameProvider for TwoNames {
    async fn bot_name(&self, bot_id: &str) -> Result<String, String> {
        Ok(if bot_id == BOT { "Ada" } else { "Ben" }.to_owned())
    }
}

/// Whether the other side has ended this stream (frames still in flight are read and dropped).
async fn stream_ended(stream: &mut TcpStream) -> bool {
    let mut chunk = [0u8; 4096];
    loop {
        match tokio::time::timeout(Duration::from_millis(100), stream.read(&mut chunk)).await {
            Err(_) => return false,
            Ok(Ok(0) | Err(_)) => return true,
            Ok(Ok(_)) => {}
        }
    }
}

/// main: two Bots viewing one shared VM keep both streams alive without ping-ponging, and unassigning one keeps the other live
#[tokio::test]
async fn two_bots_viewing_one_shared_computer_keep_both_streams_and_taking_one_off_keeps_the_other() {
    const BEN: &str = "bot-ben";
    let assigned = Arc::new(Mutex::new(BTreeSet::from([BOT.to_owned(), BEN.to_owned()])));
    let host = Arc::new(SharedHost {
        assigned: Arc::clone(&assigned),
        listeners: Mutex::new(Vec::new()),
        screen: FakeLiveScreen::new(32, 24),
    });
    let control = BotComputerControlRegistry::new();
    let (scope_of, bots_of) = (Arc::clone(&assigned), Arc::clone(&assigned));
    control.set_scope_resolver(
        move |bot_id: &str| {
            if scope_of.lock().unwrap().contains(bot_id) { "shared".to_owned() } else { bot_id.to_owned() }
        },
        move |scope: &str| {
            if scope == "shared" { bots_of.lock().unwrap().iter().cloned().collect() } else { Vec::new() }
        },
    );
    let viewer = Arc::new(BotComputerViewer::new(BotComputerViewerDependencies {
        host: host.clone(),
        sessions: host.clone(),
        control: Arc::new(control),
        bot_name: Some(Arc::new(TwoNames)),
        allowed_origins: vec!["file://".to_owned()],
        log: None,
    }));
    let ada = viewer.grant(BOT, false, None).await.unwrap();
    let (status, body, stream) = http_get(&stream_url(&ada)).await;
    assert_eq!(status, 200);
    let (body, mut ada_stream) = stream_has_frame(stream, body).await;
    assert!(String::from_utf8_lossy(&body).contains("--frame\r\nContent-Type: image/jpeg"));

    // Opening Ben's view of the same computer leaves Ada's alone.
    let ben = viewer.grant(BEN, false, None).await.unwrap();
    let (status, body, stream) = http_get(&stream_url(&ben)).await;
    assert_eq!(status, 200);
    let (body, _ben_stream) = stream_has_frame(stream, body).await;
    assert!(String::from_utf8_lossy(&body).contains("--frame\r\nContent-Type: image/jpeg"));
    assert!(!stream_ended(&mut ada_stream).await, "Ben's grant keeps Ada's stream open");
    assert_eq!(viewer.viewers(BOT), 2);
    assert_eq!(viewer.viewers(BEN), 2);

    // So does moving Ben to another computer.
    assigned.lock().unwrap().remove(BEN);
    let listeners = host.listeners.lock().unwrap().clone();
    for listener in listeners {
        listener(Some(BEN));
    }
    assert!(!stream_ended(&mut ada_stream).await, "Ada still sees the shared computer");
    viewer.close().await;
    assert!(stream_ended(&mut ada_stream).await, "closing the viewer ends it");
}

/// Sends `head` to the proxy as written and returns the answer's head.
async fn raw_exchange(origin: &str, head: &str) -> String {
    let mut stream = TcpStream::connect(origin.strip_prefix("http://").unwrap()).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let mut chunk = [0u8; 1024];
    while !answer.windows(4).any(|w| w == b"\r\n\r\n") {
        match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await.unwrap() {
            Ok(0) | Err(_) => break,
            Ok(n) => answer.extend_from_slice(&chunk[..n]),
        }
    }
    String::from_utf8_lossy(&answer).into_owned()
}

/// Rust regression: the proxy's request to the hub carries the hub's key, so nothing a page puts
/// in the query may become a line of it.
#[tokio::test]
async fn an_escaped_line_break_in_a_query_stays_a_query_value() {
    let context = setup();
    let lent = context.viewer.grant(BOT, true, None).await.unwrap();
    let url =
        format!("{}&x=1%20HTTP/1.1%0D%0AHost:%20evil.example%0D%0AOrigin:%20https://evil.example", stream_url(&lent));
    let (status, body, stream) = http_get(&url).await;
    assert_eq!(status, 200, "the hub saw only the proxy's own Host and Origin");
    let (body, _stream) = stream_has_frame(stream, body).await;
    assert!(String::from_utf8_lossy(&body).contains("--frame"));
    context.viewer.close().await;
}

/// Rust regression: a preflight is answered whole, with the methods its route takes.
#[tokio::test]
async fn a_preflight_names_the_methods_its_route_takes() {
    let context = setup();
    let lent = context.viewer.grant(BOT, true, None).await.unwrap();
    let origin = lent.grant.origin.clone();
    let host = origin.strip_prefix("http://").unwrap().to_owned();
    let path = stream_url(&lent).strip_prefix(&origin).unwrap().to_owned();
    let answer =
        raw_exchange(&origin, &format!("OPTIONS {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: file://\r\n\r\n")).await;
    assert!(answer.starts_with("HTTP/1.1 204 "), "answer: {answer}");
    assert!(answer.ends_with("\r\n\r\n"), "the head ends: {answer:?}");
    let lower = answer.to_ascii_lowercase();
    assert!(lower.contains("access-control-allow-methods: get, head\r\n"), "answer: {answer}");
    assert!(lower.contains("access-control-allow-origin: file://\r\n"), "answer: {answer}");
    context.viewer.close().await;
}

/// Rust regression: closing ends a connection that never finished its request, and the port.
#[tokio::test]
async fn closing_the_viewer_ends_a_connection_that_never_sent_its_request() {
    let context = setup();
    let lent = context.viewer.grant(BOT, true, None).await.unwrap();
    let address = lent.grant.origin.strip_prefix("http://").unwrap().to_owned();
    let mut idle = TcpStream::connect(&address).await.unwrap();
    idle.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    tokio::time::timeout(Duration::from_secs(2), context.viewer.close())
        .await
        .expect("close waits for the idle client");
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(2), idle.read_to_end(&mut rest)).await;
    assert!(ended.is_ok(), "the half-sent connection is still open");
    assert!(TcpStream::connect(&address).await.is_err(), "the port is closed");
}
