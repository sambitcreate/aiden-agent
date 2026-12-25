//! port-of: main/services/bot-computers/computer-tool.test.ts
//! Parity tests for the Bot's `computer` tool on the VNC and guest driver lanes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_tool::{
    BOT_COMPUTER_CAPTURE_MAX_EDGE, BOT_COMPUTER_CAPTURE_QUALITY, BotComputerTool, BotComputerToolState,
    BotComputerToolTurn, ComputerToolHostPort, ScreenOpenError, bot_computer_parameters_schema,
};
use aiden_bot_computers::control::{BOT_COMPUTER_GIVE_BACK_NOTE, BotComputerControlRegistry};
use aiden_bot_computers::shared::{BotComputerController, BotComputerPointer};
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerScreen,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerTakeOverSource, BotComputerVncEndpoint, CaptureFormat,
    CaptureOptions, KeyEvent, PointerEvent,
};
use aiden_computer_use::contract::{CuaDriverError, CuaDriverToolInfo};
use aiden_computer_use::driver::{CuaDriverCallOptions, CuaDriverHostFactory, CuaDriverHostLike, CuaDriverSessionLike};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

mod elements;
mod linux;

const XK_SHIFT: u32 = 0xffe1;
const XK_CONTROL: u32 = 0xffe3;
const BOT_ID: &str = "ada";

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

struct FakeScreen {
    width: u32,
    height: u32,
    oversize: bool,
    block_keys_after: Option<usize>,
    events: Mutex<Vec<ScreenEvent>>,
    captures: Mutex<Vec<CaptureCall>>,
    keys: AtomicUsize,
    closed: AtomicBool,
}

impl FakeScreen {
    fn new(width: u32, height: u32) -> Arc<Self> {
        Arc::new(Self {
            width,
            height,
            oversize: false,
            block_keys_after: None,
            events: Mutex::new(Vec::new()),
            captures: Mutex::new(Vec::new()),
            keys: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
        })
    }

    fn with_block_keys(width: u32, height: u32, after: usize) -> Arc<Self> {
        let mut screen = Arc::try_unwrap(Self::new(width, height)).ok().unwrap();
        screen.block_keys_after = Some(after);
        Arc::new(screen)
    }

    fn oversize(width: u32, height: u32) -> Arc<Self> {
        let mut screen = Arc::try_unwrap(Self::new(width, height)).ok().unwrap();
        screen.oversize = true;
        Arc::new(screen)
    }

    fn events(&self) -> Vec<ScreenEvent> {
        self.events.lock().unwrap().clone()
    }
}

#[async_trait]
impl BotComputerScreen for FakeScreen {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String> {
        let count = {
            let mut captures = self.captures.lock().unwrap();
            captures.push(CaptureCall {
                format: options.format,
                max_width: options.max_width,
                quality: options.quality,
            });
            captures.len()
        };
        let scale = if self.oversize { 1.0 } else { (options.max_width as f64 / self.width as f64).min(1.0) };
        let width = (self.width as f64 * scale).round() as u32;
        let height = (self.height as f64 * scale).round() as u32;
        Ok(BotComputerCapture {
            image: format!("jpeg {count}").into_bytes(),
            mime_type: if options.format == CaptureFormat::Jpeg { "image/jpeg" } else { "image/png" }.to_owned(),
            width,
            height,
            framebuffer_width: self.width,
            framebuffer_height: self.height,
        })
    }

    async fn capture_with_cancel(
        &self,
        options: CaptureOptions,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerCapture, String> {
        if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err("The computer action was cancelled.".to_owned());
        }
        self.capture(options).await
    }

    async fn pointer(&self, event: PointerEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(ScreenEvent::Pointer { x: event.x, y: event.y, buttons: event.buttons });
        Ok(())
    }

    async fn pointer_with_cancel(&self, event: PointerEvent, cancel: Option<CancelToken>) -> Result<(), String> {
        if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err("The computer action was cancelled.".to_owned());
        }
        self.pointer(event).await
    }

    async fn key(&self, event: KeyEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(ScreenEvent::Key { keysym: event.keysym, down: event.down });
        Ok(())
    }

    async fn key_with_cancel(&self, event: KeyEvent, cancel: Option<CancelToken>) -> Result<(), String> {
        let count = self.keys.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(after) = self.block_keys_after
            && count > after
            && let Some(cancel) = cancel
        {
            cancel.cancelled().await;
            return Err("The computer action was cancelled.".to_owned());
        }
        self.key(event).await
    }

    async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/* ───────────────────────────── fake host ───────────────────────────── */

struct FakeToolHost {
    _control: BotComputerControlRegistry,
    screen: Arc<FakeScreen>,
    screen_failure: Mutex<Option<ScreenOpenError>>,
    connection: Mutex<BotComputerConnection>,
    reasons: Mutex<Vec<BotComputerStartReason>>,
    pointers: Mutex<Vec<BotComputerPointer>>,
    activity: Mutex<Vec<Option<String>>>,
    touches: AtomicUsize,
    guest_driver: Mutex<Option<Arc<dyn CuaDriverHostFactory>>>,
}

impl FakeToolHost {
    fn new(control: BotComputerControlRegistry, screen: Arc<FakeScreen>) -> Arc<Self> {
        Arc::new(Self {
            _control: control,
            screen,
            screen_failure: Mutex::new(None),
            connection: Mutex::new(connection(5901)),
            reasons: Mutex::new(Vec::new()),
            pointers: Mutex::new(Vec::new()),
            activity: Mutex::new(Vec::new()),
            touches: AtomicUsize::new(0),
            guest_driver: Mutex::new(None),
        })
    }

    fn set_guest_driver(&self, factory: Arc<dyn CuaDriverHostFactory>) {
        *self.guest_driver.lock().unwrap() = Some(factory);
    }

    fn restart(&self) {
        let port = self.connection.lock().unwrap().vnc.port + 1;
        *self.connection.lock().unwrap() = connection(port);
    }

    fn fail_screen(&self, error: ScreenOpenError) {
        *self.screen_failure.lock().unwrap() = Some(error);
    }

    fn touch_count(&self) -> usize {
        self.touches.load(Ordering::SeqCst)
    }

    fn last_activity(&self) -> Option<String> {
        self.activity.lock().unwrap().last().cloned().flatten()
    }
}

fn connection(port: u16) -> BotComputerConnection {
    BotComputerConnection {
        vm_name: "aiden-bot-ada".to_owned(),
        ip: "192.168.64.5".to_owned(),
        vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port, password: "vnc-secret-1234".to_owned() },
        ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
    }
}

#[async_trait]
impl ComputerToolHostPort for FakeToolHost {
    async fn ensure_running(
        &self,
        _bot_id: &str,
        reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.reasons.lock().unwrap().push(reason);
        if let Some(progress) = on_progress {
            progress("Starting Ada's computer…");
        }
        Ok(self.connection.lock().unwrap().clone())
    }

    async fn screen(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        if let Some(error) = self.screen_failure.lock().unwrap().clone() {
            return Err(error);
        }
        Ok(self.screen.clone() as Arc<dyn BotComputerScreen>)
    }

    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        Some(self.connection.lock().unwrap().clone())
    }

    fn record_pointer(&self, _bot_id: &str, pointer: BotComputerPointer) {
        self.pointers.lock().unwrap().push(pointer);
    }

    fn touch(&self, _bot_id: &str) {
        self.touches.fetch_add(1, Ordering::SeqCst);
    }

    fn set_activity(&self, _bot_id: &str, text: Option<&str>) {
        self.activity.lock().unwrap().push(text.map(ToOwned::to_owned));
    }

    async fn guest_driver(&self, _bot_id: &str) -> Option<Arc<dyn CuaDriverHostFactory>> {
        self.guest_driver.lock().unwrap().clone()
    }

    async fn sleep_ms(&self, _ms: u64, _cancel: Option<CancelToken>) -> Result<(), BotComputerError> {
        tokio::task::yield_now().await;
        Ok(())
    }
}

/* ───────────────────────────── harness ───────────────────────────── */

struct Harness {
    control: BotComputerControlRegistry,
    host: Arc<FakeToolHost>,
    fake: Arc<FakeScreen>,
    tool: Arc<BotComputerTool>,
}

struct HarnessOptions {
    width: u32,
    height: u32,
    screen: Option<Arc<FakeScreen>>,
    routine: bool,
    unattended: Option<bool>,
    unattended_wait_ms: Option<u64>,
    guest_driver: Option<Arc<dyn CuaDriverHostFactory>>,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            width: 2560,
            height: 1600,
            screen: None,
            routine: false,
            unattended: None,
            unattended_wait_ms: None,
            guest_driver: None,
        }
    }
}

impl Harness {
    fn new(options: HarnessOptions) -> Self {
        let control = BotComputerControlRegistry::new();
        let state = BotComputerToolState::new(&control);
        let fake = options.screen.unwrap_or_else(|| FakeScreen::new(options.width, options.height));
        let host = FakeToolHost::new(control.clone(), Arc::clone(&fake));
        if let Some(driver) = options.guest_driver {
            host.set_guest_driver(driver);
        }
        let tool = Arc::new(BotComputerTool::new(
            BOT_ID,
            "Ada",
            host.clone(),
            control.clone(),
            Arc::clone(&state),
            BotComputerToolTurn {
                routine: options.routine,
                unattended: options.unattended,
                element_control: false,
                give_back_budget: None,
            },
            options.unattended_wait_ms,
        ));
        Self { control, host, fake, tool }
    }

    async fn call(&self, args: Value) -> aiden_bot_computers::computer_tool::ComputerToolResult {
        self.tool.execute(&args, None).await.unwrap()
    }

    fn touches(&self) -> usize {
        self.host.touch_count()
    }
}

/* ───────────────────────────── fake guest driver ───────────────────────────── */

struct FakeDriverShared {
    bridges: AtomicUsize,
    calls: Mutex<Vec<(String, Value)>>,
    exit_on_click: bool,
    /// What `get_window_state` lists instead of its two buttons.
    elements: Option<Value>,
}

struct FakeDriverFactory(Arc<FakeDriverShared>);

struct FakeDriverHost(Arc<FakeDriverShared>);

struct FakeDriverSession(Arc<FakeDriverShared>);

/// The fixture is `JSON.stringify(BotComputerParameters)` from main's `computer-schema.ts` (f50cd3847e).
/// Some providers refuse a choice without a `type`, and a model needs to hear that `action` is required.
#[test]
fn the_published_parameters_are_mains() {
    let main: Value = serde_json::from_str(include_str!("../fixtures/computer-tool-schema.json")).unwrap();
    assert_eq!(bot_computer_parameters_schema(), main);
}

fn driver_schema() -> aiden_json::Value {
    let props: serde_json::Map<String, Value> = [
        "pid",
        "window_id",
        "app",
        "include_screenshot",
        "include_accessibility_tree",
        "max_elements",
        "tree_format",
        "since",
        "max_image_dimension",
        "element_token",
        "button",
        "modifier",
        "delivery_mode",
        "target",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), json!({})))
    .collect();
    aiden_json::to_value(&json!({
        "type": "object",
        "additionalProperties": false,
        "properties": props,
    }))
    .unwrap()
}

fn tool_info(name: &str, token: bool) -> CuaDriverToolInfo {
    let mut capabilities = BTreeSet::new();
    if token {
        capabilities.insert("accessibility.element_tokens".to_owned());
    }
    CuaDriverToolInfo {
        name: name.to_owned(),
        description: None,
        input_schema: Some(driver_schema()),
        capabilities,
        read_only: None,
        destructive: None,
        idempotent: None,
        open_world: None,
    }
}

#[async_trait]
impl CuaDriverHostFactory for FakeDriverFactory {
    async fn create_host(&self, _cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        self.0.bridges.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeDriverHost(Arc::clone(&self.0))))
    }
}

#[async_trait]
impl CuaDriverHostLike for FakeDriverHost {
    async fn create_session(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        Ok(Arc::new(FakeDriverSession(Arc::clone(&self.0))))
    }
    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

#[async_trait]
impl CuaDriverSessionLike for FakeDriverSession {
    fn ready(&self) -> bool {
        true
    }
    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        [
            tool_info("list_windows", false),
            tool_info("list_apps", false),
            tool_info("get_window_state", false),
            tool_info("click", true),
            tool_info("double_click", true),
            tool_info("right_click", true),
            tool_info("bring_to_front", false),
        ]
        .into_iter()
        .map(|info| (info.name.clone(), info))
        .collect()
    }
    async fn call_tool(
        &self,
        name: &str,
        args: aiden_json::Object,
        _options: CuaDriverCallOptions,
    ) -> Result<aiden_json::Value, CuaDriverError> {
        let args_value: Value = serde_json::to_value(&args).unwrap_or(Value::Null);
        self.0.calls.lock().unwrap().push((name.to_owned(), args_value.clone()));
        let raw = match name {
            "list_windows" => {
                let app = args_value.get("app").and_then(Value::as_str).unwrap_or("Safari");
                if app == "TextEdit" {
                    json!({"content": [], "structuredContent": {"windows": []}})
                } else {
                    json!({
                        "content": [],
                        "structuredContent": {
                            "windows": [{
                                "pid": 10,
                                "window_id": 99,
                                "app_name": app,
                                "title": "Example",
                                "is_on_screen": true
                            }]
                        }
                    })
                }
            }
            "list_apps" => json!({
                "content": [],
                "structuredContent": {"apps": [{"pid": 10, "name": "Safari"}]}
            }),
            "get_window_state" => json!({
                "content": [],
                "structuredContent": {
                    "snapshot_id": "snap1",
                    "elements": self.0.elements.clone().unwrap_or_else(|| json!([
                        {"element_index": 0, "role": "AXButton", "label": "First", "element_token": "s1234abcd:0"},
                        {"element_index": 1, "role": "AXButton", "label": "Second", "element_token": "s1234abcd:1"}
                    ]))
                }
            }),
            "click" | "double_click" | "right_click" => {
                if self.0.exit_on_click {
                    return Err(CuaDriverError::new("connection_closed", "the guest bridge dropped"));
                }
                json!({
                    "content": [{"type": "text", "text": "clicked"}],
                    "structuredContent": {
                        "effect": "confirmed",
                        "route": "accessibility",
                        "delivery": {"mode": "background"}
                    }
                })
            }
            _ => json!({
                "content": [],
                "structuredContent": {"effect": "confirmed", "route": "accessibility"}
            }),
        };
        Ok(aiden_json::to_value(&raw).unwrap())
    }
    async fn close(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

fn guest_lane(options: GuestOptions) -> (Harness, Arc<FakeDriverShared>) {
    let shared = Arc::new(FakeDriverShared {
        bridges: AtomicUsize::new(0),
        calls: Mutex::new(Vec::new()),
        exit_on_click: options.exit_on_click,
        elements: options.elements,
    });
    let factory: Arc<dyn CuaDriverHostFactory> = Arc::new(FakeDriverFactory(Arc::clone(&shared)));
    let harness = Harness::new(HarnessOptions { guest_driver: Some(factory), ..Default::default() });
    (harness, shared)
}

#[derive(Default)]
struct GuestOptions {
    exit_on_click: bool,
    elements: Option<Value>,
}

impl FakeDriverShared {
    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
    fn bridges(&self) -> usize {
        self.bridges.load(Ordering::SeqCst)
    }
}

/* ───────────────────────────── VNC lane tests ───────────────────────────── */

/// ts: every action that changes the computer needs an intent; looking doesn't
#[tokio::test]
async fn every_action_that_changes_the_computer_needs_an_intent_looking_doesnt() {
    let h = Harness::new(HarnessOptions::default());
    let missing = h.call(json!({"action": "click", "coordinate": [10, 10]})).await;
    assert!(missing.is_error);
    assert!(missing.text.contains("needs an intent"), "text: {}", missing.text);
    for action in ["double_click", "right_click", "scroll", "type", "key", "drag"] {
        let result = h
            .call(json!({
                "action": action,
                "coordinate": [1, 1],
                "from_coordinate": [1, 1],
                "to_coordinate": [2, 2],
                "direction": "down",
                "text": "x",
                "keys": "return",
                "intent": "   "
            }))
            .await;
        assert!(result.is_error, "{action} without a real intent");
    }
    assert!(h.fake.events().is_empty(), "nothing reached the screen");
    let capture = h.call(json!({"action": "capture"})).await;
    assert!(!capture.is_error);
    assert!(capture.image_base64.is_some());
}

/// ts: coordinates are pixels of the newest capture, scaled to the framebuffer
#[tokio::test]
async fn coordinates_are_pixels_of_the_newest_capture_scaled_to_the_framebuffer() {
    let h = Harness::new(HarnessOptions { width: 2560, height: 1600, ..Default::default() });
    let early =
        h.call(json!({"action": "click", "coordinate": [100, 100], "intent": "Open the Downloads folder"})).await;
    assert!(early.is_error);
    assert!(early.text.contains("Take a capture first"), "text: {}", early.text);
    assert!(h.fake.events().is_empty());

    let shot = h.call(json!({"action": "capture"})).await;
    assert_eq!((shot.details.width, shot.details.height), (Some(1280), Some(800)));
    assert!(shot.text.contains("1280×800 pixels"), "text: {}", shot.text);

    let clicked = h.call(json!({"action": "click", "coordinate": [640, 400], "intent": "Click Place order"})).await;
    assert!(!clicked.is_error, "text: {}", clicked.text);
    assert_eq!(
        h.fake.events(),
        vec![
            ScreenEvent::Pointer { x: 1280, y: 800, buttons: 0 },
            ScreenEvent::Pointer { x: 1280, y: 800, buttons: 1 },
            ScreenEvent::Pointer { x: 1280, y: 800, buttons: 0 },
        ]
    );
    assert_eq!(
        h.host.pointers.lock().unwrap().last().unwrap(),
        &BotComputerPointer { x: 1280.0, y: 800.0, width: 2560.0, height: 1600.0 },
        "the viewer draws the avatar there"
    );
    assert_eq!(h.host.last_activity().as_deref(), Some("Ada is using the computer: Click Place order"));

    h.fake.events.lock().unwrap().clear();
    let _ =
        h.call(json!({"action": "right_click", "coordinate": [1280, 800], "intent": "Open the context menu"})).await;
    let pressed: Vec<ScreenEvent> = h
        .fake
        .events()
        .into_iter()
        .filter(|event| matches!(event, ScreenEvent::Pointer { buttons, .. } if *buttons != 0))
        .collect();
    assert_eq!(
        pressed,
        vec![ScreenEvent::Pointer { x: 2559, y: 1599, buttons: 4 }],
        "the far edge stays on screen, and a right click presses the right button"
    );

    let outside = h.call(json!({"action": "click", "coordinate": [1400, 10], "intent": "Click the menu"})).await;
    assert!(outside.is_error);
    assert!(outside.text.contains("outside the newest capture"), "text: {}", outside.text);

    h.fake.events.lock().unwrap().clear();
    let _ = h
        .call(json!({
            "action": "drag",
            "from_coordinate": [0, 0],
            "to_coordinate": [100, 50],
            "intent": "Drag the file to the folder"
        }))
        .await;
    let events = h.fake.events();
    let pressed: Vec<&ScreenEvent> =
        events.iter().filter(|event| matches!(event, ScreenEvent::Pointer { buttons: 1, .. })).collect();
    assert_eq!(pressed.first().copied(), Some(&ScreenEvent::Pointer { x: 0, y: 0, buttons: 1 }));
    assert_eq!(pressed.last().copied(), Some(&ScreenEvent::Pointer { x: 200, y: 100, buttons: 1 }));
    assert_eq!(
        events.last(),
        Some(&ScreenEvent::Pointer { x: 200, y: 100, buttons: 0 }),
        "the drag ends released at its target"
    );
}

/// ts: a capture is a JPEG at most 1280 px on its long side, at quality 70
#[tokio::test]
async fn a_capture_is_a_jpeg_at_most_1280_px_on_its_long_side_at_quality_70() {
    let wide = Harness::new(HarnessOptions { width: 3840, height: 2160, ..Default::default() });
    let shot = wide.call(json!({"action": "capture"})).await;
    assert_eq!(
        wide.fake.captures.lock().unwrap().as_slice(),
        &[CaptureCall {
            format: CaptureFormat::Jpeg,
            max_width: BOT_COMPUTER_CAPTURE_MAX_EDGE,
            quality: Some(BOT_COMPUTER_CAPTURE_QUALITY)
        }]
    );
    assert_eq!(shot.image_mime.as_deref(), Some("image/jpeg"));
    assert!(shot.details.width.unwrap().max(shot.details.height.unwrap()) <= BOT_COMPUTER_CAPTURE_MAX_EDGE);

    let portrait = Harness::new(HarnessOptions { width: 1600, height: 2560, ..Default::default() });
    let tall = portrait.call(json!({"action": "capture"})).await;
    assert!(tall.details.height.unwrap() <= BOT_COMPUTER_CAPTURE_MAX_EDGE, "height {:?}", tall.details.height);
    let captures = portrait.fake.captures.lock().unwrap().clone();
    assert_eq!(captures.len(), 2, "a portrait screen is captured again, bounded by its height");
    assert!(captures[1].max_width < BOT_COMPUTER_CAPTURE_MAX_EDGE);

    let oversize =
        Harness::new(HarnessOptions { screen: Some(FakeScreen::oversize(2560, 1600)), ..Default::default() });
    let refused = oversize.call(json!({"action": "capture"})).await;
    assert!(refused.is_error);
    assert!(refused.image_base64.is_none(), "an unbounded image never reaches the model");
}

/// ts: while the person has the computer nothing is captured; the call waits for Give back
#[tokio::test]
async fn while_the_person_has_the_computer_nothing_is_captured_the_call_waits_for_give_back() {
    let h = Harness::new(HarnessOptions::default());
    h.control.take_over(BOT_ID, BotComputerTakeOverSource::Viewer);
    let tool = Arc::clone(&h.tool);
    let pending = tokio::spawn(async move { tool.execute(&json!({"action": "capture"}), None).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!pending.is_finished(), "the call waits");
    assert!(h.fake.captures.lock().unwrap().is_empty(), "the model never sees the screen while the person has it");
    h.control.give_back(BOT_ID);
    let result = pending.await.unwrap().unwrap();
    assert_eq!(result.text, BOT_COMPUTER_GIVE_BACK_NOTE);
    assert!(result.image_base64.is_none());
    assert!(h.fake.captures.lock().unwrap().is_empty());
    assert_eq!(h.touches(), 1, "Give back restarts the idle timer, as any finished call does");
}

/// ts: Take over interrupts the action, nothing stays held, and Give back returns the note
#[tokio::test]
async fn take_over_interrupts_the_action_nothing_stays_held_and_give_back_returns_the_note() {
    let h =
        Harness::new(HarnessOptions { screen: Some(FakeScreen::with_block_keys(2560, 1600, 1)), ..Default::default() });
    let _ = h.call(json!({"action": "capture"})).await;
    let tool = Arc::clone(&h.tool);
    // "A" is Shift + a: the second key event (a down) never completes.
    let typing = tokio::spawn(async move {
        tool.execute(&json!({"action": "type", "text": "Ab", "intent": "Type the search terms"}), None).await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    h.control.take_over(BOT_ID, BotComputerTakeOverSource::Input);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let last_key = h.fake.events().into_iter().rev().find(|event| matches!(event, ScreenEvent::Key { .. }));
    assert_eq!(
        last_key,
        Some(ScreenEvent::Key { keysym: XK_SHIFT, down: false }),
        "Shift is released after the interruption"
    );
    let touches_while_held = h.touches();
    h.control.give_back(BOT_ID);
    let result = typing.await.unwrap().unwrap();
    assert_eq!(result.text, BOT_COMPUTER_GIVE_BACK_NOTE);
    assert!(h.touches() > touches_while_held, "the idle timer restarts when the call ends, after Give back");

    let before = h.fake.events().len();
    let click = h.call(json!({"action": "click", "coordinate": [10, 10], "intent": "Click Search"})).await;
    assert!(click.is_error);
    assert_eq!(click.text, BOT_COMPUTER_GIVE_BACK_NOTE);
    assert_eq!(h.fake.events().len(), before);
    let _ = h.call(json!({"action": "capture"})).await;
    let clicked = h.call(json!({"action": "click", "coordinate": [10, 10], "intent": "Click Search"})).await;
    assert!(!clicked.is_error, "text: {}", clicked.text);
}

/// ts: on a routine or Telegram turn, a computer the person keeps using is given up after a bounded wait
#[tokio::test]
async fn on_a_routine_or_telegram_turn_a_computer_the_person_keeps_using_is_given_up_after_a_bounded_wait() {
    for turn in [("routine", Some(true), None), ("telegram", None, Some(true))] {
        let h = Harness::new(HarnessOptions {
            width: 2560,
            height: 1600,
            routine: turn.1.unwrap_or(false),
            unattended: turn.2,
            unattended_wait_ms: Some(40),
            ..Default::default()
        });
        h.control.take_over(BOT_ID, BotComputerTakeOverSource::Viewer);
        let result = tokio::time::timeout(Duration::from_secs(2), h.tool.execute(&json!({"action": "capture"}), None))
            .await
            .unwrap_or_else(|_| panic!("{}: the run doesn't wait for a person who isn't there to answer", turn.0))
            .unwrap();
        assert!(result.is_error);
        assert!(
            result.text.contains("still using Ada's computer") && result.text.contains("say in your reply"),
            "text: {}",
            result.text
        );
        assert!(h.fake.captures.lock().unwrap().is_empty(), "nothing is captured while the person has it");
        assert_eq!(h.control.controller(BOT_ID), BotComputerController::Person, "the person keeps the computer");

        // Taken over in the middle of an action, too.
        h.control.give_back(BOT_ID);
        let typing = Harness::new(HarnessOptions {
            width: 2560,
            height: 1600,
            screen: Some(FakeScreen::with_block_keys(2560, 1600, 1)),
            routine: turn.1.unwrap_or(false),
            unattended: turn.2,
            unattended_wait_ms: Some(40),
            ..Default::default()
        });
        let _ = typing.call(json!({"action": "capture"})).await;
        let tool = Arc::clone(&typing.tool);
        let pending = tokio::spawn(async move {
            tool.execute(&json!({"action": "type", "text": "Ab", "intent": "Type the search terms"}), None).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        typing.control.take_over(BOT_ID, BotComputerTakeOverSource::Input);
        let interrupted = tokio::time::timeout(Duration::from_secs(2), pending).await.unwrap().unwrap().unwrap();
        assert!(interrupted.text.contains("still using Ada's computer"), "text: {}", interrupted.text);
    }
    // A person's own turn keeps waiting for Give back.
    let attended = Harness::new(HarnessOptions { unattended_wait_ms: Some(40), ..Default::default() });
    attended.control.take_over(BOT_ID, BotComputerTakeOverSource::Viewer);
    let tool = Arc::clone(&attended.tool);
    let pending = tokio::spawn(async move { tool.execute(&json!({"action": "capture"}), None).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!pending.is_finished(), "a person's own turn keeps waiting for Give back");
    attended.control.give_back(BOT_ID);
    let result = pending.await.unwrap().unwrap();
    assert_eq!(result.text, BOT_COMPUTER_GIVE_BACK_NOTE);
}

/// ts: a capture from an earlier run of the computer doesn't place a click
#[tokio::test]
async fn a_capture_from_an_earlier_run_of_the_computer_doesnt_place_a_click() {
    let h = Harness::new(HarnessOptions::default());
    let _ = h.call(json!({"action": "capture"})).await;
    h.host.restart();
    let click = h.call(json!({"action": "click", "coordinate": [10, 10], "intent": "Click Search"})).await;
    assert!(click.is_error);
    assert!(click.text.contains("restarted"), "text: {}", click.text);
    assert!(h.fake.events().is_empty());
}

/// ts: a routine starts the computer for the routine; a person's turn for the tool
#[tokio::test]
async fn a_routine_starts_the_computer_for_the_routine_a_persons_turn_for_the_tool() {
    let routine = Harness::new(HarnessOptions { routine: true, ..Default::default() });
    let _ = routine.call(json!({"action": "capture"})).await;
    assert_eq!(*routine.host.reasons.lock().unwrap(), vec![BotComputerStartReason::Routine]);
    let attended = Harness::new(HarnessOptions::default());
    let _ = attended.call(json!({"action": "capture"})).await;
    assert_eq!(*attended.host.reasons.lock().unwrap(), vec![BotComputerStartReason::Tool]);
    assert_eq!(attended.touches(), 1, "the idle timer restarts after each call");
}

/// ts: typing sends US-keyboard keys and never echoes the text; line breaks are refused
#[tokio::test]
async fn typing_sends_us_keyboard_keys_and_never_echoes_the_text_line_breaks_are_refused() {
    let h = Harness::new(HarnessOptions::default());
    let typed = h.call(json!({"action": "type", "text": "Hi!", "intent": "Type the greeting"})).await;
    assert!(!typed.is_error, "text: {}", typed.text);
    assert!(!typed.text.contains("Hi!"), "text: {}", typed.text);
    assert!(typed.text.contains("3 characters"), "text: {}", typed.text);
    assert_eq!(
        h.fake.events(),
        vec![
            ScreenEvent::Key { keysym: XK_SHIFT, down: true },
            ScreenEvent::Key { keysym: 0x68, down: true },
            ScreenEvent::Key { keysym: 0x68, down: false },
            ScreenEvent::Key { keysym: XK_SHIFT, down: false },
            ScreenEvent::Key { keysym: 0x69, down: true },
            ScreenEvent::Key { keysym: 0x69, down: false },
            ScreenEvent::Key { keysym: XK_SHIFT, down: true },
            ScreenEvent::Key { keysym: 0x31, down: true },
            ScreenEvent::Key { keysym: 0x31, down: false },
            ScreenEvent::Key { keysym: XK_SHIFT, down: false },
        ]
    );
    h.fake.events.lock().unwrap().clear();
    let multiline = h.call(json!({"action": "type", "text": "line one\nline two", "intent": "Type the note"})).await;
    assert!(multiline.is_error);
    assert!(h.fake.events().is_empty(), "a line break could submit a form: nothing is typed");
}

/// ts: key chords hold their modifiers around the key; destructive shortcuts are refused
#[tokio::test]
async fn key_chords_hold_their_modifiers_around_the_key_destructive_shortcuts_are_refused() {
    let h = Harness::new(HarnessOptions::default());
    let _ = h.call(json!({"action": "key", "keys": "cmd+s", "intent": "Save the document"})).await;
    assert_eq!(
        h.fake.events(),
        vec![
            ScreenEvent::Key { keysym: XK_CONTROL, down: true },
            ScreenEvent::Key { keysym: 0x73, down: true },
            ScreenEvent::Key { keysym: 0x73, down: false },
            ScreenEvent::Key { keysym: XK_CONTROL, down: false },
        ]
    );
    h.fake.events.lock().unwrap().clear();
    let quit = h.call(json!({"action": "key", "keys": "cmd+q", "intent": "Quit the app"})).await;
    assert!(quit.is_error);
    assert!(h.fake.events().is_empty());
}

/// ts: the model never sees the VNC password in an error
#[tokio::test]
async fn the_model_never_sees_the_vnc_password_in_an_error() {
    let h = Harness::new(HarnessOptions::default());
    h.host.fail_screen(ScreenOpenError::Other(
        "RFB handshake failed for vnc://:vnc-secret-1234@127.0.0.1:5901".to_owned(),
    ));
    let failed = h.call(json!({"action": "capture"})).await;
    assert!(failed.is_error);
    assert!(!failed.text.contains("vnc-secret-1234") && !failed.text.contains("5901"), "text: {}", failed.text);
    h.host.fail_screen(ScreenOpenError::Bot(BotComputerError::new(
        BotComputerErrorCode::Stale,
        "Ada's computer is missing or incomplete. Reset it in the Bot's profile.",
    )));
    let stale = h.call(json!({"action": "capture"})).await;
    assert_eq!(stale.text, "Ada's computer is missing or incomplete. Reset it in the Bot's profile.");
}

/// ts: stopping the reply stops the call instead of reporting a failure
#[tokio::test]
async fn stopping_the_reply_stops_the_call_instead_of_reporting_a_failure() {
    let h = Harness::new(HarnessOptions::default());
    h.control.take_over(BOT_ID, BotComputerTakeOverSource::Viewer);
    let cancel = CancelToken::new();
    let tool = Arc::clone(&h.tool);
    let token = cancel.clone();
    let pending = tokio::spawn(async move { tool.execute(&json!({"action": "capture"}), Some(token)).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), pending).await.unwrap().unwrap();
    assert!(matches!(result, Err(BotComputerError { code: BotComputerErrorCode::Cancelled, .. })));
}

/* ───────────────────────────── guest driver lane tests ───────────────────────────── */

/// ts: with element control, capture with app adds the app's numbered elements to the screenshot
#[tokio::test]
async fn with_element_control_capture_with_app_adds_the_apps_numbered_elements_to_the_screenshot() {
    let (h, driver) = guest_lane(GuestOptions::default());
    let shot = h.call(json!({"action": "capture", "app": "Safari"})).await;
    assert!(!shot.is_error, "text: {}", shot.text);
    assert!(shot.image_base64.is_some(), "one image: the computer's screen");
    assert_eq!(h.fake.captures.lock().unwrap().len(), 1, "the screenshot is the VNC screen, as on the VNC lane");
    assert!(shot.text.contains("Safari, window \"Example\""), "text: {}", shot.text);
    assert!(shot.text.lines().any(|line| line == "[0] AXButton \"First\""), "text: {}", shot.text);
    assert!(shot.text.lines().any(|line| line == "[1] AXButton \"Second\""), "text: {}", shot.text);
    assert_eq!(shot.details.lane, Some("driver"));
    assert_eq!(shot.details.element_count, Some(2));
    let calls = driver.calls();
    let read = calls.iter().find(|(name, _)| name == "get_window_state").unwrap();
    assert_eq!(
        read.1.get("include_screenshot").and_then(Value::as_bool),
        Some(false),
        "the guest driver is asked for elements only, never pixels"
    );
}

/// ts: an element click goes through the guest driver, and the numbers end once anything acts
#[tokio::test]
async fn an_element_click_goes_through_the_guest_driver_and_the_numbers_end_once_anything_acts() {
    let (h, driver) = guest_lane(GuestOptions::default());
    let _ = h.call(json!({"action": "capture", "app": "Safari"})).await;
    let clicked = h.call(json!({"action": "click", "element": 1, "intent": "Click Second"})).await;
    assert!(!clicked.is_error, "text: {}", clicked.text);
    assert_eq!(clicked.text, "Clicked [1] AXButton \"Second\".");
    let clicks: Vec<(String, Value)> = driver.calls().into_iter().filter(|(name, _)| name == "click").collect();
    assert_eq!(clicks.len(), 1);
    let token = clicks[0].1.get("element_token").and_then(Value::as_str).unwrap();
    assert!(token.starts_with("s1234abcd:1"), "the click names element 1 of the captured snapshot: {token}");
    assert!(h.fake.events().is_empty(), "no VNC pointer events for an element click");

    let again = h.call(json!({"action": "click", "element": 1, "intent": "Click Second"})).await;
    assert!(again.is_error);
    assert!(again.text.contains("capture with app again"), "text: {}", again.text);
    assert_eq!(
        driver.calls().iter().filter(|(name, _)| name == "click").count(),
        1,
        "a spent number never reaches the guest"
    );

    // A screen action ends the numbers too: the screen may no longer match them.
    let _ = h.call(json!({"action": "capture", "app": "Safari"})).await;
    let _ = h.call(json!({"action": "type", "text": "hello", "intent": "Type the search terms"})).await;
    let after_typing = h.call(json!({"action": "click", "element": 0, "intent": "Click First"})).await;
    assert!(after_typing.is_error);
    assert_eq!(driver.calls().iter().filter(|(name, _)| name == "click").count(), 1);
}

/// ts: an element click whose guest bridge dropped after the guest got it may have happened: the Bot looks before any retry
#[tokio::test]
async fn an_element_click_whose_guest_bridge_dropped_may_have_happened_the_bot_looks_before_any_retry() {
    let (h, driver) = guest_lane(GuestOptions { exit_on_click: true, ..Default::default() });
    let _ = h.call(json!({"action": "capture", "app": "Safari"})).await;
    let clicked = h.call(json!({"action": "click", "element": 1, "intent": "Click Second"})).await;
    assert_eq!(driver.calls().iter().filter(|(name, _)| name == "click").count(), 1, "the guest received the click");
    assert!(clicked.is_error);
    assert!(clicked.text.contains("may already have happened"), "text: {}", clicked.text);
    assert!(clicked.text.to_lowercase().contains("capture"), "text: {}", clicked.text);
    assert!(
        !clicked.text.to_lowercase().contains("try again"),
        "never an invitation to repeat it blindly: {}",
        clicked.text
    );
    let again = h.call(json!({"action": "click", "element": 1, "intent": "Click Second"})).await;
    assert!(again.is_error);
    assert_eq!(driver.calls().iter().filter(|(name, _)| name == "click").count(), 1);
}

/// ts: element numbers from before the person held the computer, or from another app's absence, don't act
#[tokio::test]
async fn element_numbers_from_before_the_person_held_the_computer_or_from_another_apps_absence_dont_act() {
    let (h, driver) = guest_lane(GuestOptions::default());
    let _ = h.call(json!({"action": "capture", "app": "Safari"})).await;
    h.control.take_over(BOT_ID, BotComputerTakeOverSource::Viewer);
    h.control.give_back(BOT_ID);
    let stale = h.call(json!({"action": "click", "element": 0, "intent": "Click First"})).await;
    assert!(stale.is_error);
    assert!(stale.text.contains("Capture with app first"), "text: {}", stale.text);
    assert!(!driver.calls().iter().any(|(name, _)| name == "click"));

    let missing = h.call(json!({"action": "capture", "app": "TextEdit"})).await;
    assert!(!missing.is_error, "the screenshot still arrives: {}", missing.text);
    assert!(missing.image_base64.is_some());
    assert!(missing.text.contains("coordinates of the screenshot"), "text: {}", missing.text);
    let click = h.call(json!({"action": "click", "element": 0, "intent": "Click First"})).await;
    assert!(click.is_error);
}

/// ts: while the person has the computer, a capture with app reaches neither the screen nor the guest driver
#[tokio::test]
async fn while_the_person_has_the_computer_a_capture_with_app_reaches_neither_the_screen_nor_the_guest_driver() {
    let (h, driver) = guest_lane(GuestOptions::default());
    h.control.take_over(BOT_ID, BotComputerTakeOverSource::SignIn);
    let tool = Arc::clone(&h.tool);
    let pending = tokio::spawn(async move { tool.execute(&json!({"action": "capture", "app": "Safari"}), None).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(h.fake.captures.lock().unwrap().is_empty());
    assert_eq!(driver.bridges(), 0, "no bridge to the guest opens while the person has the computer");
    h.control.give_back(BOT_ID);
    let result = pending.await.unwrap().unwrap();
    assert_eq!(result.text, BOT_COMPUTER_GIVE_BACK_NOTE);
    assert!(result.image_base64.is_none());
    assert!(driver.calls().is_empty());
}

/// ts: a hand-over gets a fresh guest bridge for the next element step
#[tokio::test]
async fn a_hand_over_gets_a_fresh_guest_bridge_for_the_next_element_step() {
    let (h, driver) = guest_lane(GuestOptions::default());
    let _ = h.call(json!({"action": "capture", "app": "Safari"})).await;
    assert_eq!(driver.bridges(), 1);
    let _ = h.call(json!({"action": "capture", "app": "Safari"})).await;
    assert_eq!(driver.bridges(), 1, "one bridge serves the run while control stays with the Bot");
    h.control.take_over(BOT_ID, BotComputerTakeOverSource::SignIn);
    h.control.give_back(BOT_ID);
    let _ = h.call(json!({"action": "capture", "app": "Safari"})).await;
    assert_eq!(driver.bridges(), 2, "after Give back the guest driver is reached afresh (sign-in stops it)");
}

/// ts: without element control, app and element are explained instead of acting
#[tokio::test]
async fn without_element_control_app_and_element_are_explained_instead_of_acting() {
    let h = Harness::new(HarnessOptions::default());
    let shot = h.call(json!({"action": "capture", "app": "Safari"})).await;
    assert!(!shot.is_error);
    assert!(shot.image_base64.is_some());
    assert!(shot.text.contains("no element control"), "text: {}", shot.text);
    assert_eq!(shot.details.lane, None);
    let click = h.call(json!({"action": "click", "element": 0, "intent": "Click First"})).await;
    assert!(click.is_error);
    assert!(click.text.contains("act with coordinates"), "text: {}", click.text);
    assert!(h.fake.events().is_empty());
}

/// ts: element and app only go with the actions that use them
#[tokio::test]
async fn element_and_app_only_go_with_the_actions_that_use_them() {
    let h = Harness::new(HarnessOptions::default());
    let _ = h.call(json!({"action": "capture"})).await;
    for args in [
        json!({"action": "click", "element": 0, "coordinate": [1, 1], "intent": "Click First"}),
        json!({"action": "type", "element": 0, "text": "x", "intent": "Type x"}),
        json!({"action": "click", "app": "Safari", "coordinate": [1, 1], "intent": "Click First"}),
        json!({"action": "click", "element": 1.5, "intent": "Click First"}),
    ] {
        let result = h.call(args.clone()).await;
        assert!(result.is_error, "{args}");
    }
    assert!(h.fake.events().is_empty());
}

/// Rust regression: a drag's steps land on the nearest pixel (`Math.round`), and a point outside
/// the capture is named by its own argument.
#[tokio::test]
async fn a_drag_moves_through_rounded_points_and_names_the_coordinate_that_is_outside() {
    let h = Harness::new(HarnessOptions { width: 1280, height: 800, ..Default::default() });
    h.call(json!({"action": "capture"})).await;
    h.fake.events.lock().unwrap().clear();
    let dragged = h
        .call(json!({"action": "drag", "from_coordinate": [100, 10], "to_coordinate": [90, 20], "intent": "Move it"}))
        .await;
    assert!(!dragged.is_error, "text: {}", dragged.text);
    let moves: Vec<(u16, u16)> = h
        .fake
        .events()
        .iter()
        .filter_map(|event| match event {
            ScreenEvent::Pointer { x, y, buttons: 1 } => Some((*x, *y)),
            _ => None,
        })
        .collect();
    let expected: Vec<(u16, u16)> = std::iter::once((100, 10))
        .chain((1..=12).map(|step| {
            let part = 10.0 * f64::from(step) / 12.0;
            ((100.0 - part + 0.5).floor() as u16, (10.0 + part + 0.5).floor() as u16)
        }))
        .collect();
    assert_eq!(moves, expected);

    for (from, to, label) in [([2000, 10], [90, 20], "from_coordinate"), ([100, 10], [90, 2000], "to_coordinate")] {
        let outside =
            h.call(json!({"action": "drag", "from_coordinate": from, "to_coordinate": to, "intent": "Move it"})).await;
        assert!(outside.is_error);
        assert!(outside.text.starts_with(&format!("{label} is outside the newest capture")), "text: {}", outside.text);
    }
}

/// Rust regression: stopping the reply while the person holds the computer restarts its idle timer
/// too (`finally` in TS).
#[tokio::test]
async fn stopping_the_reply_during_the_wait_for_give_back_restarts_the_idle_timer() {
    let h = Harness::new(HarnessOptions::default());
    h.control.take_over("ada", BotComputerTakeOverSource::Viewer);
    let before = h.touches();
    let cancel = CancelToken::new();
    cancel.cancel();
    let stopped = h.tool.execute(&json!({"action": "capture"}), Some(cancel)).await;
    assert!(stopped.is_err());
    assert_eq!(h.touches(), before + 1);
}
