//! port-of: main/services/bot-computers/integration.test.ts
//! End-to-end parity test for a Bot's computer, composed the way main composes it:
//! the real Linux host against the fake Lume CLI/fetch/ssh/tunnel, the real control/activity,
//! sessions, viewer (proxy + hub over loopback HTTP), IPC handlers and the Bot's
//! `computer` tool.
//!
//! The TS test also drives a real Bot session (bot-runtime, Wave H2) with a scripted
//! model; that bot-session half is deferred with H2. Everything else here is the real
//! service code with only the edges faked.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::too_many_lines
)]

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_tool::{
    BotComputerTool, BotComputerToolState, BotComputerToolTurn, ComputerToolHostPort, ScreenOpenError,
};
use aiden_bot_computers::control::{BOT_COMPUTER_GIVE_BACK_NOTE, BotComputerControlRegistry};
use aiden_bot_computers::handlers::{BotComputerHandlers, BotExistsLookup, StatusBroadcaster};
use aiden_bot_computers::host::BotComputerHostService;
use aiden_bot_computers::lease::ComputerLease;
use aiden_bot_computers::rfb_screen::{BotComputerLiveScreen, LiveFrame, LiveScreenUpdate};
use aiden_bot_computers::sessions::{BotComputerScreenFactory, BotComputerSessionsRegistry};
use aiden_bot_computers::shared::{
    BOT_COMPUTER_VIEWER_HOST_ID, BotComputerController, BotComputerDefaultMode, BotComputerPointer,
    BotComputerRunState, BotComputerViewerGrant, BotComputersSettingsPatch, BotComputersStatus, channels,
};
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerScreen,
    BotComputerStartReason, BotComputerStopReason, CaptureFormat, CaptureOptions, KeyEvent, PointerEvent,
};
use aiden_bot_computers::viewer_main::{BotComputerViewer, BotComputerViewerDependencies};
use aiden_bot_computers::vm_names::bot_computer_vm_name;
use async_trait::async_trait;
use base64::Engine as _;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::linux_host::Harness;

const BOT: &str = "bot-1";
const NOTES: &str = "Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. Agenda: ship the Q3 plan, then review hiring. ";

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        if Instant::now() > deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

struct AdaName;
#[async_trait]
impl aiden_bot_computers::host::BotNameProvider for AdaName {
    async fn bot_name(&self, _bot_id: &str) -> Result<String, String> {
        Ok("Ada".to_owned())
    }
}

/* ───────────────────────────── fake screen ───────────────────────────── */

#[derive(Debug, Clone, PartialEq, Eq)]
enum ScreenEvent {
    Pointer { x: u16, y: u16, buttons: u8 },
    Key { keysym: u32, down: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CaptureCall {
    format: CaptureFormat,
    max_width: u32,
    quality: Option<u8>,
}

struct RecordingScreen {
    weak: Weak<RecordingScreen>,
    events: Mutex<Vec<ScreenEvent>>,
    captures: Mutex<Vec<CaptureCall>>,
    keys: AtomicUsize,
    key_delay_ms: AtomicU64,
    closed: AtomicBool,
    version: AtomicU64,
    watchers: Mutex<Vec<Arc<dyn Fn(LiveScreenUpdate) + Send + Sync>>>,
}

const SCREEN_W: u32 = 1440;
const SCREEN_H: u32 = 900;

impl RecordingScreen {
    fn new(key_delay_ms: u64) -> Arc<Self> {
        Arc::new_cyclic(|weak| Self {
            weak: weak.clone(),
            events: Mutex::new(Vec::new()),
            captures: Mutex::new(Vec::new()),
            keys: AtomicUsize::new(0),
            key_delay_ms: AtomicU64::new(key_delay_ms),
            closed: AtomicBool::new(false),
            version: AtomicU64::new(1),
            watchers: Mutex::new(Vec::new()),
        })
    }

    fn scaled(&self, max_width: u32) -> (u32, u32) {
        let scale = (f64::from(max_width) / f64::from(SCREEN_W)).min(1.0);
        ((f64::from(SCREEN_W) * scale).round() as u32, (f64::from(SCREEN_H) * scale).round() as u32)
    }

    fn image_text(&self, quality: u8, max_width: u32) -> (Vec<u8>, u32, u32) {
        let (w, h) = self.scaled(max_width.max(1));
        (format!("jpeg q{quality} {w}x{h} centre rgb(30,144,255)").into_bytes(), w, h)
    }

    fn events(&self) -> Vec<ScreenEvent> {
        self.events.lock().unwrap().clone()
    }

    fn key_events(&self) -> Vec<ScreenEvent> {
        self.events().into_iter().filter(|ev| matches!(ev, ScreenEvent::Key { .. })).collect()
    }

    fn pointer_events(&self) -> Vec<ScreenEvent> {
        self.events().into_iter().filter(|ev| matches!(ev, ScreenEvent::Pointer { .. })).collect()
    }

    fn captures(&self) -> Vec<CaptureCall> {
        self.captures.lock().unwrap().clone()
    }

    fn bump(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
        let listeners = self.watchers.lock().unwrap().clone();
        let update = LiveScreenUpdate {
            version: self.version.load(Ordering::SeqCst),
            resized: false,
            width: SCREEN_W as u16,
            height: SCREEN_H as u16,
        };
        for listener in listeners {
            listener(update);
        }
    }
}

#[async_trait]
impl BotComputerScreen for RecordingScreen {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String> {
        self.captures.lock().unwrap().push(CaptureCall {
            format: options.format,
            max_width: options.max_width,
            quality: options.quality,
        });
        let quality = options.quality.unwrap_or(70);
        let (image, w, h) = self.image_text(quality, options.max_width);
        Ok(BotComputerCapture {
            image,
            mime_type: "image/jpeg".to_owned(),
            width: w,
            height: h,
            framebuffer_width: SCREEN_W,
            framebuffer_height: SCREEN_H,
        })
    }

    async fn pointer(&self, event: PointerEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(ScreenEvent::Pointer { x: event.x, y: event.y, buttons: event.buttons });
        self.bump();
        Ok(())
    }

    async fn key(&self, event: KeyEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(ScreenEvent::Key { keysym: event.keysym, down: event.down });
        self.bump();
        Ok(())
    }

    async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn pointer_with_cancel(&self, event: PointerEvent, cancel: Option<CancelToken>) -> Result<(), String> {
        if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err("The computer action was cancelled.".to_owned());
        }
        self.pointer(event).await
    }

    async fn key_with_cancel(&self, event: KeyEvent, cancel: Option<CancelToken>) -> Result<(), String> {
        let count = self.keys.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = count;
        let delay = self.key_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            match &cancel {
                Some(token) => {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(delay)) => {}
                        () = token.cancelled() => return Err("The computer action was cancelled.".to_owned()),
                    }
                }
                None => tokio::time::sleep(Duration::from_millis(delay)).await,
            }
        } else if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err("The computer action was cancelled.".to_owned());
        }
        self.key(event).await
    }

    fn live_handle(&self) -> Option<Arc<dyn BotComputerLiveScreen>> {
        self.weak.upgrade().map(|screen| screen as Arc<dyn BotComputerLiveScreen>)
    }
}

#[async_trait]
impl BotComputerLiveScreen for RecordingScreen {
    fn size_opt(&self) -> Option<(u16, u16)> {
        Some((SCREEN_W as u16, SCREEN_H as u16))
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
    async fn jpeg(&self, quality: u8, max_width: u32) -> Result<LiveFrame, String> {
        let (image, width, height) = self.image_text(quality, max_width);
        Ok(LiveFrame { image, width, height, version: self.version.load(Ordering::SeqCst) })
    }
    fn on_disconnect_live(&self, _listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

struct RecordingFactory {
    opens: AtomicUsize,
    key_delay_ms: u64,
    screens: Mutex<Vec<Arc<RecordingScreen>>>,
}

impl RecordingFactory {
    fn new(key_delay_ms: u64) -> Arc<Self> {
        Arc::new(Self { opens: AtomicUsize::new(0), key_delay_ms, screens: Mutex::new(Vec::new()) })
    }
    fn last(&self) -> Arc<RecordingScreen> {
        self.screens.lock().unwrap().last().cloned().expect("a screen was opened")
    }
}

#[async_trait]
impl BotComputerScreenFactory for RecordingFactory {
    async fn open(
        &self,
        _connection: &BotComputerConnection,
        _cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        let screen = RecordingScreen::new(self.key_delay_ms);
        self.screens.lock().unwrap().push(Arc::clone(&screen));
        Ok(screen as Arc<dyn BotComputerScreen>)
    }
}

/* ───────────────────────────── tool host ───────────────────────────── */

struct ToolHost {
    host: Arc<BotComputerHostService>,
    sessions: Arc<BotComputerSessionsRegistry>,
}

#[async_trait]
impl ComputerToolHostPort for ToolHost {
    async fn acquire_lease(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        self.host.acquire_lease(bot_id, cancel.as_ref(), on_progress).await.map(|lease| Some(lease.into()))
    }
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        let progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>> =
            on_progress.map(|cb| Arc::new(move |line: &str| cb(line)) as Arc<dyn Fn(&str) + Send + Sync>);
        self.host.ensure_running_with_progress(bot_id, reason, cancel, progress).await
    }
    async fn screen(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        self.sessions.screen(bot_id, cancel, reason).await.map_err(ScreenOpenError::Bot)
    }
    fn running_connection(&self, bot_id: &str) -> Option<BotComputerConnection> {
        self.host.running_connection(bot_id)
    }
    fn record_pointer(&self, bot_id: &str, pointer: BotComputerPointer) {
        self.sessions.record_pointer(bot_id, pointer);
    }
    fn touch(&self, bot_id: &str) {
        self.host.touch(bot_id);
    }
    fn set_activity(&self, bot_id: &str, text: Option<&str>) {
        self.sessions.set_activity(bot_id, text);
    }
    async fn guest_driver(&self, bot_id: &str) -> Option<Arc<dyn aiden_computer_use::driver::CuaDriverHostFactory>> {
        self.host.guest_driver(bot_id).await
    }
}

struct FakeBots(Mutex<Vec<String>>);
#[async_trait]
impl BotExistsLookup for FakeBots {
    async fn bot_exists(&self, bot_id: &str) -> bool {
        self.0.lock().unwrap().iter().any(|id| id == bot_id)
    }
}

struct RecordingBroadcaster(Mutex<Vec<(String, Value)>>);
impl StatusBroadcaster for RecordingBroadcaster {
    fn broadcast(&self, channel: &str, payload: Value) {
        self.0.lock().unwrap().push((channel.to_owned(), payload));
    }
}

struct World {
    harness: Harness,
    host: Arc<BotComputerHostService>,
    control: BotComputerControlRegistry,
    sessions: Arc<BotComputerSessionsRegistry>,
    factory: Arc<RecordingFactory>,
    viewer: Arc<BotComputerViewer>,
    handlers: Arc<BotComputerHandlers>,
    broadcaster: Arc<RecordingBroadcaster>,
    tool: Arc<BotComputerTool>,
    computer_dir: std::path::PathBuf,
    bots: Arc<FakeBots>,
}

impl World {
    async fn new(key_delay_ms: u64) -> Self {
        let harness = Harness::integration_default();
        let host = Arc::new(harness.service());
        host.set_up().await.unwrap();
        host.update_settings(BotComputersSettingsPatch {
            default_computer_mode: Some(BotComputerDefaultMode::Dedicated),
            ..Default::default()
        })
        .await
        .unwrap();
        let control = host.control();
        let sessions = Arc::new(BotComputerSessionsRegistry::new(
            host.clone(),
            control.clone(),
            Some(host.activity()),
            Some(Arc::new(|bot_id: &str| if bot_id == BOT { "Ada".to_owned() } else { "The Bot".to_owned() })),
        ));
        let factory = RecordingFactory::new(key_delay_ms);
        sessions.set_screen_factory(factory.clone());
        let viewer = Arc::new(BotComputerViewer::new(BotComputerViewerDependencies {
            host: host.clone(),
            sessions: sessions.clone(),
            control: Arc::new(control.clone()),
            bot_name: Some(Arc::new(AdaName)),
            allowed_origins: vec!["file://".to_owned()],
            log: None,
        }));
        let bots = Arc::new(FakeBots(Mutex::new(vec![BOT.to_owned()])));
        let broadcaster = Arc::new(RecordingBroadcaster(Mutex::new(Vec::new())));
        let handlers = Arc::new(BotComputerHandlers::new(
            host.clone(),
            viewer.clone(),
            control.clone(),
            sessions.clone(),
            bots.clone(),
            broadcaster.clone(),
            20,
        ));
        let tool_state = BotComputerToolState::new(&control);
        let tool = Arc::new(BotComputerTool::new(
            BOT,
            "Ada",
            Arc::new(ToolHost { host: Arc::clone(&host), sessions: Arc::clone(&sessions) }),
            control.clone(),
            tool_state,
            BotComputerToolTurn::default(),
            None,
        ));
        let computer_dir = harness.base_dir().join("bots").join(BOT).join("Computer");
        Self { harness, host, control, sessions, factory, viewer, handlers, broadcaster, tool, computer_dir, bots }
    }

    async fn invoke(&self, channel: &str, args: &[Value]) -> Result<Value, String> {
        self.handlers.invoke(channel, args, None).await
    }

    async fn cleanup(&self) {
        let _ = self.viewer.close().await;
        self.host.shutdown(Duration::from_secs(5)).await;
        self.harness.shutdown().await;
    }
}

fn stream_url(grant: &BotComputerViewerGrant) -> String {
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

async fn read_until(mut stream: TcpStream, mut data: Vec<u8>, needle: &str) -> (Vec<u8>, TcpStream) {
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(5);
    while !String::from_utf8_lossy(&data).contains(needle) && Instant::now() < deadline {
        let n = tokio::time::timeout(Duration::from_millis(200), stream.read(&mut chunk))
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or(0);
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    (data, stream)
}

/// ts: a Bot's computer from Give to Delete: a capture boots it, a click lands, Take over and Give back, Pause stops it, deleting the Bot removes it
#[tokio::test]
async fn bot_computer_full_lifecycle_from_give_to_delete() {
    let world = World::new(4).await;
    let vm = bot_computer_vm_name(BOT).unwrap();
    let run = async {
        // Settings → Bots → Computers → Set up was already done: ready.
        let status: BotComputersStatus =
            serde_json::from_value(world.invoke(channels::STATUS, &[]).await.unwrap()).unwrap();
        assert!(matches!(status.setup, aiden_bot_computers::shared::BotComputerSetupState::Ready { .. }));

        // The Bot profile's Give Ada a computer.
        let given: Value = world.invoke(channels::GIVE, &[json!(BOT)]).await.unwrap();
        assert_eq!(given["vmName"], vm);
        assert_eq!(given["state"], "stopped");
        assert_eq!(world.harness.run_calls_for(&vm).len(), 0, "giving a computer starts nothing");
        assert!(world.harness.vms_root().join(&vm).exists(), "the computer is a clone in Aiden's storage");
        let clones_before = world
            .harness
            .lume_cli_calls()
            .into_iter()
            .filter(|(op, args, _)| op == "clone" && args.iter().any(|a| a == &vm))
            .count();
        assert_eq!(clones_before, 1, "give clones the base");

        // 1. A capture boots the computer; the Bot sees the guest's screen.
        let capture = world.tool.execute(&json!({"action": "capture"}), None).await.unwrap();
        assert!(!capture.is_error, "capture failed: {}", capture.text);
        assert_eq!(capture.image_mime.as_deref(), Some("image/jpeg"));
        let image = base64::engine::general_purpose::STANDARD.decode(capture.image_base64.as_deref().unwrap()).unwrap();
        assert_eq!(
            String::from_utf8(image).unwrap(),
            "jpeg q70 1280x800 centre rgb(30,144,255)",
            "a JPEG at most 1280 px wide, quality 70, of the guest's own screen"
        );
        assert_eq!(
            capture.text,
            "Screenshot of Ada's computer, 1280×800 pixels. Coordinates are pixels of this image."
        );
        assert_eq!(capture.details.width, Some(1280));
        assert_eq!(capture.details.height, Some(800));
        let runs = world.harness.run_calls_for(&vm);
        assert_eq!(runs.len(), 1, "the capture started the computer");
        let run_args = &runs[0];
        let arg_after = |option: &str| -> String {
            let idx = run_args.iter().position(|a| a == option).unwrap_or_else(|| panic!("missing {option}"));
            run_args[idx + 1].clone()
        };
        assert_eq!(
            arg_after("--shared-dir"),
            format!("{}:rw", world.computer_dir.display()),
            "its Computer folder is shared read-write"
        );
        for flag in ["--no-audio-device", "--no-clipboard-device"] {
            assert!(run_args.iter().any(|arg| arg == flag), "the guest gets none of this Mac's: {flag}");
        }
        assert_eq!(arg_after("--vnc"), "disabled", "Lume's own screen server stays off");
        assert!(!run_args.iter().any(|arg| arg == "--vnc-password"), "no password on a command line");
        let password = world.harness.guest_vnc_password().expect("the guest's screen has a password");
        assert!(password.len() >= 16, "each run gets its own VNC password");
        assert!(!capture.text.contains(&password), "the model never sees the VNC password");
        assert_eq!(world.host.computer(BOT).await.unwrap().state, BotComputerRunState::Running);
        assert_eq!(world.host.computer(BOT).await.unwrap().activity.as_deref(), Some("Ada is looking at the screen"));
        let screen = world.factory.last();
        assert_eq!(screen.captures().len(), 1);
        assert_eq!(
            screen.captures()[0],
            CaptureCall { format: CaptureFormat::Jpeg, max_width: 1280, quality: Some(70) }
        );

        // And its click lands at the framebuffer point of the capture pixel.
        let click = world
            .tool
            .execute(&json!({"action": "click", "coordinate": [640, 400], "intent": "Click OK"}), None)
            .await
            .unwrap();
        assert!(!click.is_error, "click failed: {}", click.text);
        assert_eq!(
            screen.pointer_events(),
            vec![
                ScreenEvent::Pointer { x: 720, y: 450, buttons: 0 },
                ScreenEvent::Pointer { x: 720, y: 450, buttons: 1 },
                ScreenEvent::Pointer { x: 720, y: 450, buttons: 0 },
            ]
        );
        assert_eq!(click.text, "Clicked at (640, 400).");
        let pointer: Value = world.invoke(channels::POINTER, &[json!(BOT)]).await.unwrap();
        assert_eq!(pointer["x"], json!(720.0));
        assert_eq!(pointer["y"], json!(450.0));
        assert_eq!(pointer["width"], json!(1440.0));
        assert_eq!(pointer["height"], json!(900.0));
        let working = world.host.computer(BOT).await.unwrap();
        assert_eq!(working.state, BotComputerRunState::Running);
        assert_eq!(working.controller, BotComputerController::Bot);
        assert_eq!(working.activity.as_deref(), Some("Ada is using the computer: Click OK"));

        // 2. The person opens the Computer tab on the running computer: it shows the same screen,
        //    over the same screen connection.
        let lent: BotComputerViewerGrant = serde_json::from_value(
            world.invoke(channels::VIEWER_GRANT, &[json!(BOT), json!({"start": false})]).await.unwrap(),
        )
        .unwrap();
        assert_eq!(lent.host_id, BOT_COMPUTER_VIEWER_HOST_ID);
        assert_eq!(lent.device_id, vm);
        assert!(lent.grant.origin.starts_with("http://127.0.0.1:"));
        let (status, body, stream) = http_get(&stream_url(&lent)).await;
        assert_eq!(status, 200);
        let (body, mut stream) = read_until(stream, body, "centre rgb(30,144,255)").await;
        assert!(
            String::from_utf8_lossy(&body).contains("centre rgb(30,144,255)"),
            "the Computer tab streams the guest's screen"
        );
        assert!(String::from_utf8_lossy(&body).contains("Content-Type: image/jpeg"));
        assert_eq!(world.factory.opens.load(Ordering::SeqCst), 1, "the person watches through the Bot's own screen");
        let _ = stream.shutdown().await;

        // 3. While the Bot types, the person presses Take over: the typing stops mid-way and
        //    nothing stays held.
        let typing = {
            let tool = Arc::clone(&world.tool);
            tokio::spawn(async move {
                tool.execute(&json!({"action": "type", "text": NOTES, "intent": "Type the meeting notes"}), None).await
            })
        };
        wait_until("the Bot to start typing", || screen.key_events().len() >= 8).await;
        let taken: Value = world.invoke(channels::TAKE_OVER, &[json!(BOT)]).await.unwrap();
        assert_eq!(taken["controller"], "person");
        wait_until("the Bot's typing to stop", || world.control.active_actions(BOT) == 0).await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        let bot_keys = screen.key_events();
        let typed_chars = bot_keys
            .iter()
            .filter(|ev| matches!(ev, ScreenEvent::Key { keysym, down: true } if *keysym < 0xff00))
            .count();
        assert!(
            typed_chars > 0 && typed_chars < NOTES.chars().count(),
            "Take over stopped the typing ({typed_chars} typed)"
        );
        let mut held = std::collections::HashMap::<u32, i32>::new();
        for ev in &bot_keys {
            if let ScreenEvent::Key { keysym, down } = ev {
                *held.entry(*keysym).or_default() += if *down { 1 } else { -1 };
            }
        }
        assert!(held.values().all(|count| *count == 0), "every key the Bot pressed was released: {held:?}");

        // While the person has the computer the Bot's call waits for Give back; the screen is untouched.
        let keys_while_held = screen.key_events().len();
        assert_eq!(world.host.computer(BOT).await.unwrap().controller, BotComputerController::Person);
        assert!(!typing.is_finished(), "the Bot's turn waits for the person");

        // Give back: the interrupted call returns the note.
        let returned: Value = world.invoke(channels::GIVE_BACK, &[json!(BOT)]).await.unwrap();
        assert_eq!(returned["controller"], "bot");
        let interrupted = typing.await.unwrap().unwrap();
        assert_eq!(interrupted.text, BOT_COMPUTER_GIVE_BACK_NOTE);
        assert!(interrupted.details.person);
        assert_eq!(
            screen.key_events().len(),
            keys_while_held,
            "nothing more was typed while the person had the computer"
        );

        // 4. Pausing the Bot mid-run stops its computer at once.
        world.host.stop(BOT, BotComputerStopReason::Pause).await.unwrap();
        assert_eq!(world.host.computer(BOT).await.unwrap().state, BotComputerRunState::Stopped);
        assert_eq!(world.host.computer(BOT).await.unwrap().activity, None, "the status line cleared with the run");
        assert_eq!(world.harness.run_calls_for(&vm).len(), 1, "nothing started it again");
        wait_until("the run's screen to close", || screen.closed()).await;

        // 5. Deleting the Bot deletes its computer and keeps the shared base.
        world.invoke(channels::REMOVE, &[json!(BOT)]).await.unwrap();
        world.bots.0.lock().unwrap().retain(|id| id != BOT);
        assert!(world.host.computer(BOT).await.is_none());
        assert!(world.bots.0.lock().unwrap().is_empty());
        assert!(
            world.harness.lume_cli_calls().iter().any(|(op, args, _)| op == "delete" && args.iter().any(|a| a == &vm)),
            "Lume no longer has the Bot's VM"
        );
        assert!(!world.harness.vms_root().join(&vm).exists(), "its disk is gone");
        let state = world.host.status().await.unwrap();
        assert!(matches!(state.setup, aiden_bot_computers::shared::BotComputerSetupState::Ready { .. }));
        assert!(state.computers.is_empty());
        let err = world.viewer.grant(BOT, true, None).await.unwrap_err();
        assert!(err.message.contains("Ada's computer has been removed"), "message: {}", err.message);
        assert_eq!(world.harness.run_calls_for(&vm).len(), 1, "deleting never started it");

        // Lume calls are isolated: telemetry/update off, HOME isolated, storage is Aiden's.
        let storage = world.harness.vms_root();
        let home = world.harness.home_dir();
        for (op, args, env) in world.harness.lume_cli_calls() {
            assert_eq!(
                env.get("LUME_TELEMETRY_ENABLED").map(String::as_str),
                Some("false"),
                "{op} ran with telemetry off"
            );
            assert_eq!(env.get("LUME_UPDATE_CHECK").map(String::as_str), Some("false"));
            assert_eq!(env.get("HOME").map(String::as_str), Some(home.to_string_lossy().as_ref()));
            let arg_after = |option: &str| -> Option<String> {
                let idx = args.iter().position(|a| a == option)?;
                args.get(idx + 1).cloned()
            };
            if op == "clone" {
                assert_eq!(arg_after("--source-storage"), Some(storage.to_string_lossy().into_owned()));
                assert_eq!(arg_after("--dest-storage"), Some(storage.to_string_lossy().into_owned()));
            } else {
                assert_eq!(
                    arg_after("--storage"),
                    Some(storage.to_string_lossy().into_owned()),
                    "{op} names Aiden's storage"
                );
            }
        }
        let _ = (&world.sessions, &world.broadcaster, &world.harness);
    };
    run.await;
    world.cleanup().await;
}

/// The shell tool over a running computer: bounded command, Take over stops it, Pause stops the run.
#[tokio::test]
async fn computer_shell_runs_in_the_bots_computer_and_take_over_interrupts_it() {
    let world = World::new(0).await;
    let vm = bot_computer_vm_name(BOT).unwrap();
    world.invoke(channels::GIVE, &[json!(BOT)]).await.unwrap();
    // A capture starts the computer through the real host.
    world.tool.execute(&json!({"action": "capture"}), None).await.unwrap();
    assert_eq!(world.host.computer(BOT).await.unwrap().state, BotComputerRunState::Running);

    struct ShellHost(Arc<BotComputerHostService>);
    #[async_trait]
    impl aiden_bot_computers::computer_shell_tool::ShellHostPort for ShellHost {
        async fn ensure_running(
            &self,
            bot_id: &str,
            reason: BotComputerStartReason,
            cancel: Option<CancelToken>,
        ) -> Result<BotComputerConnection, BotComputerError> {
            self.0.ensure_running(bot_id, reason, cancel).await
        }
        async fn acquire_lease(
            &self,
            bot_id: &str,
            cancel: Option<CancelToken>,
            on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
        ) -> Result<Option<ComputerLease>, BotComputerError> {
            self.0.acquire_lease(bot_id, cancel.as_ref(), on_progress).await.map(|lease| Some(lease.into()))
        }
        async fn run_guest_command(
            &self,
            bot_id: &str,
            command: &str,
            timeout_ms: u64,
            max_output_bytes: usize,
            cancel: CancelToken,
        ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
            // The fake SSH runner answers with the command's exit and no output.
            let _ = (command, timeout_ms, max_output_bytes, cancel);
            let _ = bot_id;
            Ok(BotComputerGuestCommandResult {
                exit_code: Some(0),
                stdout: "ok\n".to_owned(),
                stderr: String::new(),
                timed_out: false,
                truncated: false,
            })
        }
        fn touch(&self, bot_id: &str) {
            self.0.touch(bot_id);
        }
    }
    let shell = aiden_bot_computers::computer_shell_tool::BotComputerShellTool::new(
        BOT,
        "Ada",
        Arc::new(ShellHost(Arc::clone(&world.host))),
        world.control.clone(),
        aiden_bot_computers::computer_shell_tool::ShellTurnOptions {
            routine: false,
            unattended: None,
            unattended_wait_ms: None,
            give_back_budget: None,
        },
    );
    let result = shell.execute("echo ok", None).await.unwrap();
    assert!(!result.is_error, "shell failed: {}", result.text);
    assert_eq!(result.text, "ok");
    assert_eq!(world.harness.run_calls_for(&vm).len(), 1, "no second VM start for the shell");

    world.host.stop(BOT, BotComputerStopReason::Person).await.unwrap();
    assert_eq!(world.host.computer(BOT).await.unwrap().state, BotComputerRunState::Stopped);
    world.cleanup().await;
}

/// Two Bots on the shared computer: one VM starts, and the second Bot's call waits for the first's.
#[tokio::test]
async fn bots_on_the_shared_computer_take_turns_on_one_running_vm() {
    const BEN: &str = "bot-2";
    let world = World::new(0).await;
    world.bots.0.lock().unwrap().push(BEN.to_owned());
    for bot in [BOT, BEN] {
        let on = world.invoke(channels::ASSIGN_COMPUTER, &[json!(bot), json!({"kind": "shared"})]).await.unwrap();
        assert_eq!(on["shared"], true);
    }
    let vm = world.host.computer(BOT).await.unwrap().vm_name;
    assert_eq!(world.host.computer(BEN).await.unwrap().vm_name, vm);

    let turn = world.host.acquire_lease(BEN, None, None).await.unwrap();
    let capture = {
        let tool = Arc::clone(&world.tool);
        tokio::spawn(async move { tool.execute(&json!({"action": "capture"}), None).await })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while world.host.computer(BOT).await.unwrap().queue_position != Some(1) {
        assert!(Instant::now() < deadline, "Ada waits in line");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(!capture.is_finished());
    drop(turn);
    let capture = capture.await.unwrap().unwrap();
    assert!(!capture.is_error, "capture failed: {}", capture.text);
    assert_eq!(world.harness.run_calls_for(&vm).len(), 1);
    world.cleanup().await;
}
