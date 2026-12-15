//! Desktop wiring for Simulators & Devices (`aiden-devices` + `aiden-feature-devices`).
//!
//! Owns the real [`DeviceService`] runtime for this app: consent, host lifecycle, simctl/adb/hub,
//! peer devices, SSH hosts, sessions, screenshots and sharing. Production ports spawn real
//! binaries only on explicit user or agent action; tests inject fakes through
//! [`set_test_ports_factory`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, Platform, SystemClock};
use aiden_devices::client::ax::AxNode;
use aiden_devices::client::{
    AndroidFoldController, AndroidFoldSnapshot, AndroidFoldState, DeviceControlsState, DeviceEventFeed,
    DeviceGrantCache, DeviceRevealAction, DeviceWorkspaceStore, DuoCommand, FoldPosture, FoldState,
    IOS_MSG_DUO_CONTROL, IOS_TAG_CONTROL_REPLY, MiniPlayerGeometry, WorkspaceStorage, android_fold_url,
    device_event_feed_url, device_reveal_action, device_tab_key, displayed_ax_screen, foreground_feed_url,
    hid_usage_for_code, paste_host_clipboard_to_device, read_android_fold_response,
};
use aiden_devices::device_feature_ipc::{DeviceFeatureIpcPort, dispatch_device_feature_ipc};
use aiden_devices::device_features::{
    DeviceFeatureFileOps, DeviceFeatureHubClient, DeviceFeatureServicePort, DeviceFeatures, FeatureCommandRunner,
    HostClipboard, HostFeatureRunner, ResolvedLocalTarget,
};
use aiden_devices::device_hub_proxy::{
    DeviceHubProxyServer, PinnedTls, ProxyHubResolver, ProxyHubTarget, renderer_proxy_origins,
};
use aiden_devices::device_ipc::{DeviceIpcReply, DeviceIpcSender, DeviceIpcService, dispatch_device_ipc_document};
use aiden_devices::device_recording::{ChildExit, DeviceRecorder, DeviceRecorderDeps, RecorderChild, RecorderSignal};
use aiden_devices::device_runtime::{
    DeviceFetchPort, DevicePeerService, DeviceProxyFactory, DeviceProxyHandle, DeviceService, DeviceServicePorts,
    DeviceServiceView, HubResolver, LocalDeviceHostPort, register_shared_device_service,
    unregister_shared_device_service,
};
use aiden_devices::device_stream::{
    MjpegFrameParser, StreamHttpConnection, WsClient, WsMessage, decode_jpeg_frame, device_hub_url,
    ios_display_rotation, ios_hardware_keyboard_packet, ios_key_packet, ios_multi_touch_packet, ios_raw_point,
    ios_screen_size, ios_touch_packet, parse_ios_screen_config, tagged_json,
};
use aiden_devices::feature_flag::{DEVICES_FEATURE_FLAG, is_devices_enabled};
use aiden_devices::peer_devices::{
    DeviceHubUpstream, DevicePeerHost, PeerDeviceError, PeerDevices, PeerRegistryPort, PeerSimulator,
    PeerSimulatorListing,
};
use aiden_devices::shared::device_ssh_hosts::{
    DeviceHostCheck, SshDeviceHostConfig, new_ssh_device_host_id, validate_ssh_device_host_draft,
};
use aiden_devices::shared::devices::{
    DeviceActionInput, DeviceConsentKind, DeviceHostKind, DeviceHostStatus, DeviceOrientationValue, DevicePlatform,
    DeviceServiceState, DeviceSession, DeviceSessionOpenedBy, DeviceSettings, LOCAL_DEVICE_HOST_ID,
};
use aiden_devices::shared::{
    DeviceFeatureTarget, DeviceRecordingInfo, DeviceRecordingStatus, DeviceRecordingStopReason, DeviceSaveResult,
    LocalTimestamp, device_capture_file_name,
};
use aiden_devices::trackpad_scroll_end::{TrackpadInputSink, handle_trackpad_input_event};
use aiden_feature_devices::features::{AxOverlayStatus, DeviceLiveGuard};
use aiden_feature_devices::{
    DEVICE_MINI_PLAYER_CHROME_HEIGHT, DeviceMiniPlayerRect, DevicesCommand, DevicesHost, DevicesUiState,
    HostMaintenanceUi, SshHostRowState, ToolUpdateNotice, ViewerStreamStatus, acquire_viewer_grant,
    apply_event_feed_updates, device_mini_player, device_mini_player_source, devices_panel, finish_device_action,
    floating_device_kind, ingest_foreground_chunk, read_device_settings, simulator_settings,
    simulator_ssh_hosts_section_with_host, ssh_host_editor_form,
};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, alert_dialog, dialog, dialog_footer,
};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el};

use crate::app::{App, AppPaths, WakeSlot};
use crate::hosts::kit;

type TestPortsFactory = Arc<dyn Fn(&Path, &EnvSnapshot) -> DeviceServicePorts + Send + Sync>;

thread_local! {
    static TEST_PORTS_FACTORY: RefCell<Option<TestPortsFactory>> = const { RefCell::new(None) };
}

/// Test seam: the next desktop `App` launches with these fake device ports. Call
/// [`clear_test_ports_factory`] when the test finishes.
pub fn set_test_ports_factory(factory: impl Fn(&Path, &EnvSnapshot) -> DeviceServicePorts + Send + Sync + 'static) {
    TEST_PORTS_FACTORY.with(|slot| *slot.borrow_mut() = Some(Arc::new(factory)));
}

/// Clears the test ports override.
pub fn clear_test_ports_factory() {
    TEST_PORTS_FACTORY.with(|slot| *slot.borrow_mut() = None);
}

/// `COMPOSER_IMAGE_UNAVAILABLE` (`renderer/lib/composer-attach.ts`).
const COMPOSER_IMAGE_UNAVAILABLE: &str =
    "The chat composer is not available. Return to this chat's composer, then try again.";
/// How long quitting waits for the hub, the agent daemon and recorders to stop.
const QUIT_TIMEOUT: Duration = Duration::from_secs(10);

/// What a finished job does on the UI thread.
type Completion = Box<dyn FnOnce(&mut App, &mut Tx) + Send>;
type DeviceJob = Box<dyn FnOnce(&mut DeviceService) -> Completion + Send>;
type FeatureJob = Box<dyn FnOnce(&mut FeatureHost) -> Option<Completion> + Send>;

/// How often the feature thread moves running recordings along (limits, stops, sweeps).
const RECORDING_TICK: Duration = Duration::from_millis(250);
/// What quitting still allows recorders after the running commands were ended.
const RECORDER_STOP_GRACE: Duration = Duration::from_secs(1);

/// `DEVICE_STREAM_RETRY_DELAY_MS`: the pause before a dropped or refused stream is opened again.
const STREAM_RETRY_DELAY: Duration = Duration::from_secs(1);

/// `(host_id, device_id)`.
type SessionKey = (String, String);

/// A decoded frame, shared so the UI thread never copies its pixels.
#[derive(Clone)]
struct LiveFrame {
    width: u32,
    height: u32,
    rgba: Arc<[u8]>,
}

/// One live-viewer change from a stream worker to the UI thread.
enum StreamUpdate {
    Status { key: SessionKey, status: ViewerStreamStatus },
    InputConnected { key: SessionKey, connected: bool },
    Orientation { key: SessionKey, orientation: DeviceOrientationValue },
    Duo { key: SessionKey, state: aiden_devices::client::DuoControlState },
}

/// One input message for a session's WebSocket input worker.
enum StreamInput {
    Pointer {
        phase: String,
        x: f64,
        y: f64,
        second: Option<(f64, f64)>,
    },
    Key {
        code: String,
    },
    /// One key phase (`down` or `up`) of a paced shortcut such as Cmd+V.
    KeyEvent {
        code: String,
        phase: String,
    },
    /// A Duo hinge request awaiting a `0x90` control reply.
    Duo {
        request_id: u64,
        command: DuoCommand,
    },
}

/// What a session's stream last reported, kept while another session is on screen.
#[derive(Clone, Copy)]
struct StreamLink {
    status: ViewerStreamStatus,
    input_connected: bool,
}

/// The picture on screen. Frames go into one [`rune::Image`] so the last one stays visible while
/// the next decodes, and the next starts only when that decode ends: a newer one would cancel it,
/// and a fast stream would then never show anything.
struct Canvas {
    cache: rune::ImageCache,
    image: rune::Image,
    idle: Arc<AtomicBool>,
}

impl Canvas {
    fn new(mailbox: &Arc<Mailbox>) -> Self {
        let idle = Arc::new(AtomicBool::new(false));
        let (decoded, mailbox) = (Arc::clone(&idle), Arc::downgrade(mailbox));
        let cache = rune::ImageCache::new(Arc::new(move || {
            decoded.store(true, Ordering::SeqCst);
            if let Some(mailbox) = mailbox.upgrade() {
                mailbox.post(|updates| updates.decoded = true);
            }
        }));
        let image = cache.rgba(1, 1, vec![0; 4]);
        idle.store(true, Ordering::SeqCst);
        Self { cache, image, idle }
    }

    /// Starts showing `frame`; `false` while the one before it is still decoding.
    fn present(&self, frame: &LiveFrame) -> bool {
        if !self.idle.swap(false, Ordering::SeqCst) {
            return false;
        }
        self.cache.rgba_into(self.image.pixels(), frame.width, frame.height, Arc::clone(&frame.rgba));
        true
    }
}

/// A session's live stream workers (stopped when the session closes or the app quits).
struct StreamSession {
    stop: Arc<AtomicBool>,
    input: Sender<StreamInput>,
}

#[derive(Default)]
struct Updates {
    done: Vec<Completion>,
    snapshot: Option<DeviceServiceState>,
    stream: Vec<StreamUpdate>,
    /// The newest frame per session: frames that arrive faster than they are shown replace it.
    frames: HashMap<SessionKey, LiveFrame>,
    /// A frame finished decoding, so the next may start.
    decoded: bool,
    /// Foreground-app SSE chunks from a simulator's feed worker.
    foreground: Vec<(SessionKey, Vec<u8>)>,
    /// Event log / logcat SSE chunks from a feed worker.
    event_log: Vec<(SessionKey, Vec<u8>)>,
    /// A feed connection ended: `(session, is_event_log, failed)`.
    feed_ended: Vec<(SessionKey, bool, bool)>,
    /// Every recording the feature thread knows, when that list changed.
    recordings: Option<Vec<DeviceRecordingInfo>>,
}

/// What the device threads leave for the UI thread, which [`poll`] picks up.
#[derive(Default)]
struct Mailbox {
    updates: Mutex<Updates>,
    wake: Mutex<WakeSlot>,
    closing: AtomicBool,
}

impl Mailbox {
    fn post(&self, change: impl FnOnce(&mut Updates)) {
        change(&mut self.updates.lock().unwrap_or_else(PoisonError::into_inner));
        self.wake.lock().unwrap_or_else(PoisonError::into_inner).wake();
    }

    fn take(&self) -> Updates {
        std::mem::take(&mut *self.updates.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Runs device work in the order it was asked for, off the UI thread: `simctl`, `adb`, `npm` and
/// `ssh` take from milliseconds to minutes.
fn device_worker(
    service: &Mutex<DeviceService>,
    view: &DeviceServiceView,
    jobs: &Receiver<DeviceJob>,
    mailbox: &Mailbox,
) {
    while let Ok(job) = jobs.recv() {
        if mailbox.closing.load(Ordering::SeqCst) {
            return;
        }
        let mut service = service.lock().unwrap_or_else(PoisonError::into_inner);
        let completion = job(&mut service);
        // The view already has any close or revoke that landed while the job held the service.
        let snapshot = view.state();
        drop(service);
        mailbox.post(|updates| {
            updates.done.push(completion);
            updates.snapshot = Some(snapshot);
        });
    }
}

// ---------------------------------------------------------------------------
// Production device power features (`DeviceFeatures`, IPC ports, recorder deps)
// ---------------------------------------------------------------------------

/// Runs feature commands through the local device host.
struct DesktopCommandRunner(Arc<dyn LocalDeviceHostPort>);

impl aiden_devices::device_actions::DeviceCommandRunner for DesktopCommandRunner {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &aiden_devices::device_actions::DeviceCommandOptions,
    ) -> Result<aiden_devices::device_actions::DeviceCommandResult, String> {
        self.0.run_with(command, args, options)
    }
}

/// The production service port behind [`DeviceFeatures`]: real local host, real service state.
struct DesktopFeatureService {
    service: Arc<Mutex<DeviceService>>,
    view: Arc<DeviceServiceView>,
    host: Arc<dyn LocalDeviceHostPort>,
    runner: DesktopCommandRunner,
}

impl DesktopFeatureService {
    fn lock(&self) -> std::sync::MutexGuard<'_, DeviceService> {
        self.service.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl DeviceFeatureServicePort for DesktopFeatureService {
    fn local_target(&mut self, host_id: &str, device_id: &str, booted: bool) -> Result<ResolvedLocalTarget, String> {
        let (ready, device) = self.lock().local_target(host_id, device_id, booted)?;
        Ok(ResolvedLocalTarget { device, hub_origin: ready.hub_origin, env: self.host.command_env() })
    }

    fn refresh_local(&mut self) -> Result<(), String> {
        self.lock().refresh_local();
        Ok(())
    }

    fn state(&self) -> DeviceServiceState {
        self.view.state()
    }

    fn screenshot(&mut self, host_id: &str, device_id: &str) -> Result<Vec<u8>, String> {
        self.lock().screenshot(host_id, device_id)
    }

    fn shutdown_local(&mut self, host_id: &str, device_id: &str) -> Result<(), String> {
        self.lock().shutdown_local(host_id, device_id)
    }

    fn runner(&mut self) -> &mut dyn aiden_devices::device_actions::DeviceCommandRunner {
        &mut self.runner
    }

    fn shared_runner(&self) -> Option<Arc<dyn FeatureCommandRunner>> {
        Some(Arc::new(HostFeatureRunner(Arc::clone(&self.host))))
    }
}

/// A real child process for the feature recorder (`simctl recordVideo`, `adb shell screenrecord`).
struct DesktopRecorderChild {
    child: Mutex<Option<Child>>,
    exited: Mutex<Option<ChildExit>>,
}

impl DesktopRecorderChild {
    fn poll(&self) -> Option<ChildExit> {
        if let Some(exit) = *self.exited.lock().unwrap_or_else(PoisonError::into_inner) {
            return Some(exit);
        }
        let mut guard = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let child = guard.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                use std::os::unix::process::ExitStatusExt as _;
                let exit = ChildExit {
                    code: status.code(),
                    signal: match status.signal() {
                        Some(2) => Some(RecorderSignal::SigInt),
                        Some(9) => Some(RecorderSignal::SigKill),
                        _ => None,
                    },
                };
                *self.exited.lock().unwrap_or_else(PoisonError::into_inner) = Some(exit);
                Some(exit)
            }
            _ => None,
        }
    }
}

impl RecorderChild for DesktopRecorderChild {
    fn exit_status(&self) -> Option<ChildExit> {
        self.poll()
    }

    fn kill(&mut self, signal: RecorderSignal) {
        let mut guard = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(child) = guard.as_mut() else { return };
        if let Ok(Some(status)) = child.try_wait() {
            use std::os::unix::process::ExitStatusExt as _;
            *self.exited.lock().unwrap_or_else(PoisonError::into_inner) = Some(ChildExit {
                code: status.code(),
                signal: match status.signal() {
                    Some(2) => Some(RecorderSignal::SigInt),
                    Some(9) => Some(RecorderSignal::SigKill),
                    _ => None,
                },
            });
            return;
        }
        let pid = child.id();
        match signal {
            RecorderSignal::SigInt => {
                if let Ok(pid) = i32::try_from(pid)
                    && let Some(pid) = rustix::process::Pid::from_raw(pid)
                {
                    let _ignored = rustix::process::kill_process(pid, rustix::process::Signal::INT);
                }
            }
            RecorderSignal::SigKill => {
                let _ignored = child.kill();
            }
        }
    }
}

/// Real process spawning and temp files for the feature recorder.
struct DesktopRecorderDeps {
    recordings_dir: PathBuf,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    next_id: AtomicU64,
}

impl DeviceRecorderDeps for DesktopRecorderDeps {
    fn spawn(
        &mut self,
        command: &str,
        args: &[String],
        env: Option<&std::collections::HashMap<String, String>>,
    ) -> Result<Box<dyn RecorderChild>, String> {
        let mut cmd = Command::new(command);
        cmd.args(args);
        if let Some(env) = env {
            cmd.env_clear().envs(env);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let child = cmd.spawn().map_err(|e| e.to_string())?;
        Ok(Box::new(DesktopRecorderChild { child: Mutex::new(Some(child)), exited: Mutex::new(None) }))
    }

    fn temp_dir(&mut self) -> Result<PathBuf, String> {
        std::fs::create_dir_all(&self.recordings_dir).map_err(|e| e.to_string())?;
        Ok(self.recordings_dir.clone())
    }

    fn file_size(&self, file: &Path) -> Option<u64> {
        std::fs::metadata(file).ok().map(|m| m.len())
    }

    fn remove_file(&mut self, file: &Path) {
        drop(std::fs::remove_file(file));
    }

    fn new_id(&mut self) -> String {
        let now = (self.now_ms)();
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("rec-{:x}-{:x}", now.unsigned_abs(), seq)
    }

    fn now_ms(&self) -> i64 {
        (self.now_ms)()
    }
}

/// Desktop filesystem operations for saving captures.
struct DesktopFiles;

impl DeviceFeatureFileOps for DesktopFiles {
    fn move_file(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        if std::fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::fs::copy(from, to).map_err(|e| e.to_string())?;
        drop(std::fs::remove_file(from));
        Ok(())
    }

    fn remove_file(&mut self, file: &Path) -> Result<(), String> {
        match std::fs::remove_file(file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn write_file(&mut self, file: &Path, bytes: &[u8]) -> Result<(), String> {
        std::fs::write(file, bytes).map_err(|e| e.to_string())
    }
}

/// The clipboard text the UI thread read (`tx.read_clipboard`) and text copied out for `tx.copy`.
#[derive(Default)]
struct ClipboardState {
    read_text: String,
    read_formats: Vec<String>,
    written: Option<String>,
}

#[derive(Clone, Default)]
struct DesktopClipboard {
    inner: Arc<Mutex<ClipboardState>>,
}

impl DesktopClipboard {
    fn set_read(&self, text: &str) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        state.read_text = text.to_owned();
        state.read_formats = if text.is_empty() { Vec::new() } else { vec!["text/plain".to_owned()] };
    }

    fn take_written(&self) -> Option<String> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).written.take()
    }
}

impl HostClipboard for DesktopClipboard {
    fn read_text(&self) -> String {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).read_text.clone()
    }

    fn available_formats(&self) -> Vec<String> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).read_formats.clone()
    }

    fn write_text(&mut self, text: &str) {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).written = Some(text.to_owned());
    }
}

/// Types clipboard text into an emulator through its hub's serve-emu route.
struct DesktopHubClient {
    fetch: Arc<dyn DeviceFetchPort>,
}

impl DeviceFeatureHubClient for DesktopHubClient {
    fn post_text(&mut self, hub_origin: &str, serial: &str, text: &str) -> Result<(), String> {
        const HUB_TEXT_TIMEOUT_MS: u64 = 30_000;
        let device: String = url::form_urlencoded::byte_serialize(serial.as_bytes()).collect();
        let url = format!("{hub_origin}/vendor/serve-emu/api/text?device={device}");
        let body = serde_json::json!({ "text": text }).to_string();
        let response =
            self.fetch.fetch("POST", &url, Some(body.as_bytes()), HUB_TEXT_TIMEOUT_MS).map_err(|e| e.to_string())?;
        if response.ok {
            return Ok(());
        }
        let detail = response
            .json()
            .and_then(|payload| payload.get("error").and_then(serde_json::Value::as_str).map(str::to_owned))
            .filter(|detail| !detail.is_empty());
        Err(match detail {
            Some(detail) => format!("The emulator did not accept the text: {detail}"),
            None => format!("The emulator did not accept the text (HTTP {}).", response.status),
        })
    }
}

type DesktopFeatures =
    DeviceFeatures<DesktopFeatureService, DesktopRecorderDeps, DesktopClipboard, DesktopFiles, DesktopHubClient>;

/// Saves device workspace state (tabs, mini-player geometry, auto-float) in `rust-ui-state.json`.
struct FileWorkspaceStorage {
    path: PathBuf,
}

impl FileWorkspaceStorage {
    fn new(user_data: PathBuf) -> Self {
        Self { path: user_data.join(crate::ui_state::RUST_UI_STATE_FILE) }
    }
}

impl WorkspaceStorage for FileWorkspaceStorage {
    fn get_item(&self, key: &str) -> Result<Option<String>, String> {
        let saved = aiden_fs::read_regular_utf8_file(&self.path).ok().and_then(|text| aiden_json::parse(&text).ok());
        Ok(saved.and_then(|value| value.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned)))
    }

    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        let mut state = aiden_fs::read_regular_utf8_file(&self.path)
            .ok()
            .and_then(|text| aiden_json::parse(&text).ok())
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        state.insert(key.to_owned(), aiden_json::Value::from(value));
        let options =
            aiden_fs::WriteJson { space: Some(2), trailing_newline: true, write: aiden_fs::WriteAtomic::default() };
        aiden_fs::write_json_atomic(&self.path, &aiden_json::Value::Object(state), options).map_err(|e| e.to_string())
    }
}

/// Production proxy factory: loopback hubs come from the service resolver, paired Macs from the
/// peer trust registry with pinned TLS.
struct DesktopProxyFactory {
    allowed_origins: Vec<String>,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    registry: Option<Arc<aiden_peer::PeerHostRegistry>>,
}

struct DesktopProxyHandle {
    server: DeviceHubProxyServer,
}

impl DeviceProxyHandle for DesktopProxyHandle {
    fn mint_grant(&mut self, now_ms: i64) -> aiden_devices::shared::DeviceStreamGrant {
        self.server.mint_grant(now_ms)
    }

    fn close_host(&mut self, host_id: &str) {
        self.server.close_host(host_id);
    }

    fn close(&mut self) {
        self.server.close();
    }
}

fn paired_proxy_target(target: aiden_peer::PeerRelayTarget) -> Option<ProxyHubTarget> {
    let url = url::Url::parse(&target.trust.endpoint).ok()?;
    let origin = url.origin().ascii_serialization();
    let base = url.path().trim_end_matches('/');
    let mut headers = BTreeMap::new();
    headers.insert("authorization".to_owned(), format!("Bearer {}", target.credential));
    headers.insert("aiden-protocol-version".to_owned(), "1".to_owned());
    Some(ProxyHubTarget {
        origin,
        base_path: format!("{base}/simulators/hub"),
        headers,
        tls: Some(PinnedTls {
            ca_certificate_der_base64: target.trust.ca_certificate_der_base64,
            server_spki_sha256: target.trust.server_spki_sha256,
        }),
    })
}

impl DeviceProxyFactory for DesktopProxyFactory {
    fn start(&self, resolve_hub: HubResolver) -> Result<Box<dyn DeviceProxyHandle>, String> {
        let registry = self.registry.clone();
        let resolve: ProxyHubResolver = Arc::new(move |host_id: &str| {
            if let Some(origin) = resolve_hub(host_id) {
                return Some(ProxyHubTarget::from_origin(origin));
            }
            let registry = Arc::clone(registry.as_ref()?);
            let id = host_id.to_owned();
            let target =
                block_on_peer(async move { registry.relay_target(&id).await }).and_then(Result::ok).flatten()?;
            paired_proxy_target(target)
        });
        let server = DeviceHubProxyServer::start(
            resolve,
            self.allowed_origins.clone(),
            BTreeMap::new(),
            Arc::clone(&self.now_ms),
        )?;
        Ok(Box::new(DesktopProxyHandle { server }))
    }
}

/// Desktop state for the Devices feature.
pub struct DesktopDevicesState {
    pub enabled_by_flag: bool,
    pub host_platform: String,
    pub service: Arc<Mutex<DeviceService>>,
    /// The service's state without waiting for the job that holds it.
    view: Arc<DeviceServiceView>,
    /// The real local host, so quit can interrupt it.
    host: Arc<dyn LocalDeviceHostPort>,
    /// Types clipboard text into emulators through their hub.
    fetch: Arc<dyn DeviceFetchPort>,
    /// The feature thread's queue (erase, clipboard, recordings, capture files), once used.
    feature_jobs: Option<Sender<FeatureJob>>,
    /// The recordings the feature thread last reported.
    recordings: Vec<DeviceRecordingInfo>,
    /// Devices being erased now.
    erasing: HashSet<SessionKey>,
    /// Origins the loopback device proxy accepts from the renderer.
    proxy_origins: Vec<String>,
    proxy_now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub service_state: Option<DeviceServiceState>,
    pub ui: DevicesUiState,
    /// `userData/devices`: the folder holding `ssh-hosts.json` (TS `deps.baseDir`).
    pub ssh_store_dir: PathBuf,
    pub ssh_hosts: Vec<SshHostRowState>,
    pub controls: DeviceControlsState,
    pub android_fold: Option<FoldState>,
    pub ax_elements: Vec<AxNode>,
    pub event_log: Vec<String>,
    pub sent_inputs: Vec<String>,
    pub pasted_texts: Vec<String>,
    pub erased_devices: Vec<String>,
    pub agent_path_pinned: Option<PathBuf>,
    pub recording_elapsed_secs: Option<u32>,
    pub active_recording_id: Option<String>,
    using_production_ports: bool,
    mailbox: Arc<Mailbox>,
    /// The worker's queue, once the first job started it.
    jobs: Option<Sender<DeviceJob>>,
    /// Live stream workers per open session key `(host_id, device_id)`.
    streams: HashMap<SessionKey, StreamSession>,
    /// The newest frame of each live stream.
    last_frames: HashMap<SessionKey, LiveFrame>,
    links: HashMap<SessionKey, StreamLink>,
    /// What `ui.frame` shows, and whether its session's newest frame still has to go in.
    canvas: Option<(SessionKey, Canvas)>,
    frame_due: bool,
    /// Whether the Devices tab is on screen. A stream runs only for a screen someone can see.
    tab_visible: bool,
    /// The running simulator foreground-app feed and its stop flag.
    foreground_feed: Option<(SessionKey, Arc<AtomicBool>)>,
    /// The running event log / logcat feed and its stop flag.
    event_feed: Option<(SessionKey, DevicePlatform, Option<String>, Arc<AtomicBool>)>,
    /// The device the controls and drawer belong to.
    shown_device: Option<SessionKey>,
    /// Whether an accessibility tree read is in flight, and when the next poll is due.
    ax_in_flight: bool,
    ax_next_poll_ms: Option<i64>,
    /// Recordings whose save/discard outcome has already been handed to the user.
    handled_recordings: HashSet<String>,
    /// The Android fold controller for the shown emulator, and the session it watches.
    fold_controller: AndroidFoldController,
    fold_watching: Option<SessionKey>,
}

/// Everything the feature thread owns. [`DeviceFeatures`] waits on `simctl`, `adb` and the device
/// service for up to minutes, so it never runs on the UI thread.
struct FeatureHost {
    features: DesktopFeatures,
    clipboard: DesktopClipboard,
    service: Arc<Mutex<DeviceService>>,
    host: Arc<dyn LocalDeviceHostPort>,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl FeatureHost {
    /// One `devices:*` feature channel through the real router.
    fn ipc(
        &mut self,
        channel: &str,
        arg: Option<&serde_json::Value>,
        chosen: Option<String>,
    ) -> Result<serde_json::Value, String> {
        let now_ms = (self.now_ms)();
        let mut port = DesktopFeaturePort {
            features: &mut self.features,
            service: Arc::clone(&self.service),
            host: Arc::clone(&self.host),
            now_clock: Arc::clone(&self.now_ms),
            now_ms,
        };
        dispatch_device_feature_ipc(true, true, true, &mut port, channel, arg, None, chosen)
    }
}

/// Runs feature work in the order it was asked for and keeps running recordings moving.
fn feature_worker(mut host: FeatureHost, jobs: &Receiver<FeatureJob>, mailbox: &Mailbox) {
    let mut known = Vec::new();
    loop {
        let job = if known.is_empty() {
            match jobs.recv() {
                Ok(job) => Some(job),
                Err(_) => return,
            }
        } else {
            match jobs.recv_timeout(RECORDING_TICK) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
        let completion = job.and_then(|job| job(&mut host));
        host.features.recorder.tick();
        let recordings = host.features.recordings();
        let changed = recordings != known;
        if changed || completion.is_some() {
            mailbox.post(|updates| {
                if changed {
                    updates.recordings = Some(recordings.clone());
                }
                updates.done.extend(completion);
            });
        }
        known = recordings;
    }
}

/// The `DeviceFeatureIpcPort` over the desktop's mounted features.
struct DesktopFeaturePort<'a> {
    features: &'a mut DesktopFeatures,
    service: Arc<Mutex<DeviceService>>,
    host: Arc<dyn LocalDeviceHostPort>,
    now_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    now_ms: i64,
}

impl DeviceFeatureIpcPort for DesktopFeaturePort<'_> {
    fn erase(&mut self, target: DeviceFeatureTarget) -> Result<(bool, String), String> {
        match target.platform {
            DevicePlatform::Ios => self.features.erase_ios(&target, |_| {}),
            DevicePlatform::Android => {
                let mut deps = DesktopAndroidErase {
                    host: Arc::clone(&self.host),
                    service: Arc::clone(&self.service),
                    host_id: target.host_id.clone(),
                    device_id: target.device_id.clone(),
                    now_ms: Arc::clone(&self.now_clock),
                    wipe_boot: None,
                };
                self.features.erase_android(&target, &mut deps, |_| {})
            }
        }
    }

    fn paste_from_host(&mut self, target: DeviceFeatureTarget) -> Result<usize, String> {
        self.features.paste_from_host(&target)
    }

    fn copy_to_host(&mut self, target: DeviceFeatureTarget) -> Result<usize, String> {
        self.features.copy_to_host(&target)
    }

    fn recordings(&self) -> Vec<DeviceRecordingInfo> {
        self.features.recordings()
    }

    fn start_recording(&mut self, chat_id: &str, target: DeviceFeatureTarget) -> Result<DeviceRecordingInfo, String> {
        self.features.start_recording(chat_id, &target)
    }

    fn stop_recording(&mut self, id: &str) -> Result<DeviceRecordingInfo, String> {
        self.features.stop_recording(id)
    }

    fn save_recording(&mut self, id: &str, chosen: Option<String>) -> Result<DeviceSaveResult, String> {
        let now = local_timestamp_at(self.now_ms);
        self.features.save_recording(id, now, |_| Ok(chosen.map(PathBuf::from)))
    }

    fn discard_recording(&mut self, id: &str) -> Result<(), String> {
        self.features.recorder.discard(id);
        Ok(())
    }

    fn save_screenshot(
        &mut self,
        host_id: &str,
        device_id: &str,
        chosen: Option<String>,
    ) -> Result<DeviceSaveResult, String> {
        let now = local_timestamp_at(self.now_ms);
        self.features.save_screenshot(host_id, device_id, now, |_| Ok(chosen.map(PathBuf::from)))
    }

    fn save_framed_screenshot(
        &mut self,
        host_id: &str,
        device_id: &str,
        png: &[u8],
        chosen: Option<String>,
    ) -> Result<DeviceSaveResult, String> {
        let now = local_timestamp_at(self.now_ms);
        self.features.save_framed_screenshot(host_id, device_id, png, now, |_| Ok(chosen.map(PathBuf::from)))
    }

    fn is_saved_path(&self, path: &str) -> bool {
        self.features.is_saved_path(Path::new(path))
    }

    fn reveal_in_finder(&mut self, path: &str) {
        #[cfg(target_os = "macos")]
        {
            let _ignored = Command::new("open").args(["-R", path]).stdin(Stdio::null()).spawn();
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = path;
        }
    }
}

impl DesktopDevicesState {
    /// Runs `job` on the feature thread, starting it at the first use. `job` may answer with what
    /// to do on the UI thread.
    fn feature_job(&mut self, job: impl FnOnce(&mut FeatureHost) -> Option<Completion> + Send + 'static) {
        if !self.enabled_by_flag {
            return;
        }
        let jobs = self.feature_jobs.get_or_insert_with(|| {
            let (jobs, queue) = std::sync::mpsc::channel();
            let (service, view, host) = (Arc::clone(&self.service), Arc::clone(&self.view), Arc::clone(&self.host));
            let (fetch, now_ms, mailbox) =
                (Arc::clone(&self.fetch), Arc::clone(&self.proxy_now_ms), Arc::clone(&self.mailbox));
            let recordings_dir = self.ssh_store_dir.join("recordings");
            std::thread::spawn(move || {
                let clipboard = DesktopClipboard::default();
                let features = DeviceFeatures::new(
                    DesktopFeatureService {
                        service: Arc::clone(&service),
                        view,
                        host: Arc::clone(&host),
                        runner: DesktopCommandRunner(Arc::clone(&host)),
                    },
                    DeviceRecorder::new(DesktopRecorderDeps {
                        recordings_dir,
                        now_ms: Arc::clone(&now_ms),
                        next_id: AtomicU64::new(1),
                    }),
                    clipboard.clone(),
                    DesktopFiles,
                    DesktopHubClient { fetch },
                );
                feature_worker(FeatureHost { features, clipboard, service, host, now_ms }, &queue, &mailbox);
            });
            jobs
        });
        let _ignored = jobs.send(Box::new(job));
    }

    /// Calls a feature channel on the feature thread, then `then` on the UI thread.
    fn feature_ipc(
        &mut self,
        channel: &'static str,
        arg: serde_json::Value,
        chosen: Option<String>,
        then: impl FnOnce(&mut App, Result<serde_json::Value, String>, &mut Tx) + Send + 'static,
    ) {
        self.feature_job(move |host| {
            let result = host.ipc(channel, Some(&arg), chosen);
            Some(Box::new(move |app, tx| then(app, result, tx)))
        });
    }
}

/// `AndroidEraseDeps` over the local device host and the service's shutdown route.
struct DesktopAndroidErase {
    host: Arc<dyn LocalDeviceHostPort>,
    service: Arc<Mutex<DeviceService>>,
    host_id: String,
    device_id: String,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    wipe_boot: Option<std::thread::JoinHandle<Result<aiden_devices::device_actions::DeviceCommandResult, String>>>,
}

impl aiden_devices::android_device_feature_actions::AndroidEraseDeps for DesktopAndroidErase {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &aiden_devices::device_actions::DeviceCommandOptions,
    ) -> Result<aiden_devices::device_actions::DeviceCommandResult, String> {
        self.host.run_with(command, args, options)
    }

    fn start_wipe_boot(&mut self, command: &str, args: &[String], timeout_ms: u64) -> Result<(), String> {
        let host = Arc::clone(&self.host);
        let command = command.to_owned();
        let args = args.to_vec();
        let timeout = Some(timeout_ms);
        self.wipe_boot = Some(std::thread::spawn(move || host.run(&command, &args, timeout)));
        Ok(())
    }

    fn poll_wipe_boot(&mut self) -> Option<aiden_devices::device_actions::DeviceCommandResult> {
        let handle = self.wipe_boot.as_ref()?;
        if !handle.is_finished() {
            return None;
        }
        let handle = self.wipe_boot.take()?;
        handle.join().ok().and_then(Result::ok)
    }

    fn finish_wipe_boot(&mut self) -> aiden_devices::device_actions::DeviceCommandResult {
        if let Some(handle) = self.wipe_boot.take() {
            match handle.join() {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => {
                    aiden_devices::device_actions::DeviceCommandResult { stdout: String::new(), stderr: error, code: 1 }
                }
                Err(_) => aiden_devices::device_actions::DeviceCommandResult {
                    stdout: String::new(),
                    stderr: "The wipe boot thread stopped.".to_owned(),
                    code: 1,
                },
            }
        } else {
            aiden_devices::device_actions::DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 }
        }
    }

    fn shutdown(&mut self) -> Result<(), String> {
        self.service.lock().unwrap_or_else(PoisonError::into_inner).shutdown_local(&self.host_id, &self.device_id)
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "waits for the local emulator process while Android erase runs on the device worker"
    )]
    fn sleep(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn now_ms(&self) -> u64 {
        u64::try_from((self.now_ms)()).unwrap_or(0)
    }
}

impl DesktopFeaturePort<'_> {}

fn local_timestamp_at(now_ms: i64) -> LocalTimestamp {
    let zone = aiden_schedule::tz::system_timezone();
    let offset = aiden_schedule::tz::utc_offset_secs(&zone, now_ms.div_euclid(1000)).unwrap_or(0);
    LocalTimestamp::from_epoch_ms(now_ms, i64::from(offset) * 1000)
}

impl std::fmt::Debug for DesktopDevicesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopDevicesState")
            .field("enabled_by_flag", &self.enabled_by_flag)
            .field("host_platform", &self.host_platform)
            .field("ssh_store_dir", &self.ssh_store_dir)
            .finish_non_exhaustive()
    }
}

impl DesktopDevicesState {
    pub fn new(paths: &AppPaths, platform: Platform, env: &EnvSnapshot) -> Self {
        let host_platform = match platform {
            Platform::MacOs => "darwin",
            Platform::Linux => "linux",
            Platform::Other => "other",
        }
        .to_owned();
        // `main/services/devices/feature-flag.ts`: macOS only, with the `AIDEN_EXPERIMENTAL_DEVICES`
        // kill switch (any value other than `1`/`true` turns the feature off).
        let enabled_by_flag = is_devices_enabled(&host_platform, env.get(DEVICES_FEATURE_FLAG));
        let ssh_store_dir = paths.user_data.join("devices");
        let env_map: HashMap<String, String> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let proxy_origins = renderer_proxy_origins(&env_map);
        let mut using_production_ports = false;
        let mut service = TEST_PORTS_FACTORY.with(|slot| slot.borrow().clone()).map_or_else(
            || {
                using_production_ports = true;
                let clock = SystemClock::new();
                let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.now_ms());
                DeviceService::production(
                    ssh_store_dir.clone(),
                    enabled_by_flag,
                    &host_platform,
                    env_map.clone(),
                    Some(paths.home.clone()),
                    now,
                )
            },
            |factory| {
                let ports = factory(&ssh_store_dir, env);
                DeviceService::new(ssh_store_dir.clone(), enabled_by_flag, ports)
            },
        );
        let host = Arc::clone(&service.ports.host);
        let fetch = Arc::clone(&service.ports.fetch);
        let now_ms = Arc::clone(&service.ports.now_ms);
        if using_production_ports {
            // The desktop's proxy factory resolves paired Macs to pinned-TLS targets from the peer
            // trust registry; this Mac and SSH hosts stay loopback.
            service.ports.start_proxy = Arc::new(DesktopProxyFactory {
                allowed_origins: proxy_origins.clone(),
                now_ms: Arc::clone(&now_ms),
                registry: None,
            });
        }
        let mailbox = Arc::new(Mailbox::default());
        // Progress inside a long job (installing, starting) and changes a paired phone makes.
        service.on_state({
            let mailbox = Arc::clone(&mailbox);
            move |state| mailbox.post(|updates| updates.snapshot = Some(state.clone()))
        });
        {
            let reveal_mailbox = Arc::clone(&mailbox);
            service.on_reveal(move |chat_id, target| {
                let chat_id = chat_id.to_owned();
                let target = target.map(|t| (t.host_id.clone(), t.device_id.clone()));
                reveal_mailbox.post(|updates| {
                    updates.done.push(Box::new(move |app, tx| app.on_device_reveal(&chat_id, target.clone(), tx)));
                });
            });
        }
        let view = service.view();
        let service = Arc::new(Mutex::new(service));
        if enabled_by_flag {
            register_shared_device_service(Arc::clone(&service));
        }
        let workspace = DeviceWorkspaceStore::new(Some(Arc::new(FileWorkspaceStorage::new(paths.user_data.clone()))));
        let ui = DevicesUiState { auto_show_floating: workspace.auto_float(), workspace, ..DevicesUiState::default() };
        let mut state = Self {
            enabled_by_flag,
            host_platform,
            service,
            view,
            host,
            fetch,
            feature_jobs: None,
            recordings: vec![],
            erasing: HashSet::new(),
            proxy_origins,
            proxy_now_ms: Arc::clone(&now_ms),
            service_state: None,
            ui,
            ssh_store_dir,
            ssh_hosts: vec![],
            controls: DeviceControlsState::default(),
            android_fold: None,
            ax_elements: vec![],
            event_log: vec![],
            sent_inputs: vec![],
            pasted_texts: vec![],
            erased_devices: vec![],
            agent_path_pinned: None,
            recording_elapsed_secs: None,
            active_recording_id: None,
            using_production_ports,
            mailbox,
            jobs: None,
            streams: HashMap::new(),
            last_frames: HashMap::new(),
            links: HashMap::new(),
            canvas: None,
            frame_due: false,
            tab_visible: false,
            foreground_feed: None,
            event_feed: None,
            shown_device: None,
            ax_in_flight: false,
            ax_next_poll_ms: None,
            handled_recordings: HashSet::new(),
            fold_controller: AndroidFoldController::default(),
            fold_watching: None,
        };
        state.with_service(|_| ());
        state
    }

    /// Lets finished device work wake the event loop.
    pub fn set_wake(&mut self, wake: WakeSlot) {
        *self.mailbox.wake.lock().unwrap_or_else(PoisonError::into_inner) = wake;
    }

    /// Runs `job` on the device worker, then `then` on the UI thread.
    fn run<R: Send + 'static>(
        &mut self,
        job: impl FnOnce(&mut DeviceService) -> R + Send + 'static,
        then: impl FnOnce(&mut App, R, &mut Tx) + Send + 'static,
    ) {
        if !self.enabled_by_flag {
            return;
        }
        let jobs = self.jobs.get_or_insert_with(|| {
            let (jobs, queue) = std::sync::mpsc::channel();
            let (service, view, mailbox) =
                (Arc::clone(&self.service), Arc::clone(&self.view), Arc::clone(&self.mailbox));
            std::thread::spawn(move || device_worker(&service, &view, &queue, &mailbox));
            jobs
        });
        let job: DeviceJob = Box::new(move |service| {
            let result = job(service);
            Box::new(move |app, tx| then(app, result, tx))
        });
        let _ignored = jobs.send(job);
    }

    /// Wires the desktop's [`aiden_peer::PeerHostRegistry`] into the production [`DeviceService`]
    /// so paired Macs appear as remote device hosts. No-op when test ports are injected.
    pub fn attach_peers(&mut self, registry: Arc<aiden_peer::PeerHostRegistry>) {
        if !self.using_production_ports {
            return;
        }
        let proxy_registry = Arc::clone(&registry);
        let allowed_origins = self.proxy_origins.clone();
        let now_ms = Arc::clone(&self.proxy_now_ms);
        let adapter: Arc<dyn DevicePeerService> = Arc::new(DesktopDevicePeerService::new(registry));
        self.with_service(|s| {
            s.set_peers(Some(adapter));
            s.ports.start_proxy =
                Arc::new(DesktopProxyFactory { allowed_origins, now_ms, registry: Some(proxy_registry) });
        });
    }

    pub fn devices_enabled(&self) -> bool {
        self.enabled_by_flag
    }

    /// The launcher's Device entry opens the picker.
    pub fn open_picker(&mut self) {
        let Some(chat_id) = self.ui.active_chat_id.clone() else { return };
        self.ui.workspace.update_tabs(&chat_id, |tabs| tabs.open_picker());
        self.ui.selected_session = None;
        self.show_session(None);
    }

    /// Shows `snapshot` in the Devices tab and Settings → Simulator.
    fn apply_snapshot(&mut self, snapshot: DeviceServiceState) {
        self.agent_path_pinned = self.view.agent_shim_dir();
        if !self.enabled_by_flag {
            self.service_state = None;
            self.ssh_hosts.clear();
            return;
        }
        let previous_rows: HashMap<String, HostMaintenanceUi> =
            self.ssh_hosts.iter().map(|row| (row.config.id.clone(), row.maintenance.clone())).collect();
        let configs: BTreeMap<String, SshDeviceHostConfig> =
            snapshot.ssh_hosts.clone().unwrap_or_default().into_iter().map(|c| (c.id.clone(), c)).collect();
        self.ssh_hosts = snapshot
            .hosts
            .iter()
            .filter(|h| h.kind == DeviceHostKind::Ssh)
            .filter_map(|h| {
                let config = configs.get(&h.id).cloned()?;
                let in_progress = matches!(h.status, DeviceHostStatus::Installing | DeviceHostStatus::Starting);
                let previous = previous_rows.get(&h.id);
                let maintenance = HostMaintenanceUi {
                    in_progress,
                    active_action: previous.and_then(|row| row.active_action.clone()).filter(|_| in_progress),
                    last_error: if h.status == DeviceHostStatus::Error {
                        h.detail.clone()
                    } else {
                        previous.and_then(|row| row.last_error.clone()).filter(|_| in_progress)
                    },
                };
                Some(SshHostRowState {
                    config,
                    status: h.status,
                    error: if h.status == DeviceHostStatus::Error { h.detail.clone() } else { None },
                    last_check_message: None,
                    tools: h.tools.clone(),
                    updates: vec![],
                    maintenance,
                })
            })
            .collect();
        self.ui.updates = tool_update_notices(&snapshot);
        let busy = snapshot
            .hosts
            .iter()
            .any(|h| matches!(h.status, DeviceHostStatus::Installing | DeviceHostStatus::Starting));
        self.ui.maintenance.in_progress = busy;
        if let Some(local) = snapshot.hosts.iter().find(|h| h.id == LOCAL_DEVICE_HOST_ID) {
            if local.status == DeviceHostStatus::Error {
                self.ui.maintenance.last_error = local.detail.clone();
            } else if !busy {
                self.ui.maintenance.last_error = None;
            }
        }
        if let Some(chat_id) = self.ui.active_chat_id.clone() {
            let sessions: Vec<(String, String)> = snapshot
                .sessions
                .iter()
                .filter(|session| session.chat_id == chat_id)
                .map(|session| (session.host_id.clone(), session.device_id.clone()))
                .collect();
            self.ui.workspace.update_tabs(&chat_id, |tabs| tabs.prune_dismissed(&sessions));
        }
        self.ui.auto_show_floating = self.ui.workspace.auto_float();
        if self.feature_jobs.is_some() {
            let state = snapshot.clone();
            self.feature_job(move |host| {
                host.features.on_service_state_changed(&state);
                None
            });
        }
        self.service_state = Some(snapshot);
    }

    /// Uses the service on this thread: only for startup wiring, before any job can hold it.
    fn with_service<R>(&mut self, f: impl FnOnce(&mut DeviceService) -> R) -> R {
        let result = {
            let mut service = self.service.lock().unwrap_or_else(PoisonError::into_inner);
            f(&mut service)
        };
        let snapshot = self.view.state();
        self.apply_snapshot(snapshot);
        result
    }

    fn device_name(&self, host_id: &str, device_id: &str) -> String {
        self.service_state
            .as_ref()
            .and_then(|state| state.devices.iter().find(|d| d.host_id == host_id && d.id == device_id))
            .map_or_else(|| "Simulator".to_owned(), |device| device.name.clone())
    }

    fn device_noun(&self, host_id: &str, device_id: &str) -> &'static str {
        let android = self.service_state.as_ref().is_some_and(|state| {
            state
                .devices
                .iter()
                .any(|d| d.host_id == host_id && d.id == device_id && d.platform == DevicePlatform::Android)
        });
        if android { "emulator" } else { "simulator" }
    }

    /// The device the panel shows for the open chat, matching the feature crate's `shown_session`.
    fn current_shown_device(&self) -> Option<SessionKey> {
        let chat_id = self.ui.active_chat_id.as_deref()?;
        let tabs = self.ui.workspace.tabs(chat_id);
        if self.ui.selected_session.is_none() && tabs.picker && tabs.active.is_none() {
            return None;
        }
        let state = self.service_state.as_ref()?;
        let mut sessions = state.sessions.iter().filter(|session| {
            session.chat_id == chat_id
                && state.devices.iter().any(|d| d.host_id == session.host_id && d.id == session.device_id)
        });
        let session = match &self.ui.selected_session {
            Some((host_id, device_id)) => sessions.find(|s| &s.host_id == host_id && &s.device_id == device_id),
            None => sessions.next(),
        }?;
        Some((session.host_id.clone(), session.device_id.clone()))
    }
}

impl DesktopDevicesState {
    /// Closes a deleted chat's simulator sessions, live streams and recordings (`closeChat`,
    /// `discardForChat`). Simulators keep running. The sessions go at once; the service follows
    /// when its current job ends.
    pub fn close_chat(&mut self, chat_id: &str) {
        self.view.close_chat(chat_id);
        if let Some(state) = &mut self.service_state {
            state.sessions.retain(|session| session.chat_id != chat_id);
        }
        if self.feature_jobs.is_some() {
            let chat_id = chat_id.to_owned();
            self.feature_job(move |host| {
                host.features.discard_for_chat(&chat_id);
                None
            });
        }
        self.ui.workspace.set_floating(chat_id, None);
        self.sync_streams();
        let chat_id = chat_id.to_owned();
        self.run(move |s| s.close_chat(&chat_id), |_, (), _| {});
    }

    /// Closes the sessions of chats deleted since the last look (from the window or a phone).
    fn close_deleted_chats(&mut self, is_deleted: impl Fn(&str) -> bool) {
        let sessions = self.service_state.iter().flat_map(|state| &state.sessions);
        let gone: HashSet<String> = sessions.filter(|s| is_deleted(&s.chat_id)).map(|s| s.chat_id.clone()).collect();
        for chat_id in gone {
            self.close_chat(&chat_id);
        }
    }

    /// Puts `key`'s session on screen, or the picker for `None`.
    fn show_session(&mut self, key: Option<SessionKey>) {
        let link = key.as_ref().and_then(|key| self.links.get(key)).copied();
        self.ui.stream_status = match (&key, link) {
            (None, _) => ViewerStreamStatus::Offline,
            (Some(_), None) => ViewerStreamStatus::Connecting,
            (Some(_), Some(link)) => link.status,
        };
        self.ui.input_connected = link.is_some_and(|link| link.input_connected);
        self.ui.selected_session = key;
        self.ui.touch_dots.clear();
        self.ui.ax_hover = None;
        self.sync_streams();
    }

    /// Runs a live stream for each session on screen (the tab's and the floating player's) and
    /// stops the others, and drops a selection whose session closed.
    fn sync_streams(&mut self) {
        let state = self.service_state.as_ref().filter(|s| self.enabled_by_flag && s.consent.streaming);
        let chat_id = self.ui.active_chat_id.as_deref();
        let session_live = |key: &SessionKey| {
            state.is_some_and(|state| {
                state
                    .sessions
                    .iter()
                    .any(|s| s.host_id == key.0 && s.device_id == key.1 && chat_id.is_none_or(|chat| chat == s.chat_id))
            })
        };
        let selection_gone = self.ui.selected_session.as_ref().is_some_and(|key| !session_live(key));
        let floating_gone = self.ui.floating_session.as_ref().is_some_and(|key| !session_live(key));
        // The live screen uses the hub's MJPEG compatibility stream (iOS Simulators). The H.264
        // Android stream needs a platform decoder the Rune app does not have yet.
        let streams = |key: &SessionKey| {
            state.is_some_and(|state| {
                state.devices.iter().any(|d| d.host_id == key.0 && d.id == key.1 && d.platform == DevicePlatform::Ios)
            })
        };
        let in_tab = self.ui.selected_session.as_ref().filter(|_| self.tab_visible && !selection_gone);
        let floating = self.ui.floating_session.as_ref().filter(|_| !floating_gone);
        let shown: HashSet<SessionKey> = in_tab.into_iter().chain(floating).cloned().collect();
        let desired: HashSet<SessionKey> = shown.iter().filter(|key| streams(key)).cloned().collect();

        self.streams.retain(|key, stream| {
            let keep = desired.contains(key);
            stream.stop.fetch_or(!keep, Ordering::SeqCst);
            keep
        });
        self.last_frames.retain(|key, _| desired.contains(key));
        self.links.retain(|key, _| shown.contains(key));
        // Android input and controls go through the device service, so the viewer is ready
        // without an input WebSocket; the video stream is a separate platform decoder.
        let android_shown: Vec<SessionKey> = shown
            .iter()
            .filter(|key| {
                state.is_some_and(|state| {
                    state
                        .devices
                        .iter()
                        .any(|d| d.host_id == key.0 && d.id == key.1 && d.platform == DevicePlatform::Android)
                })
            })
            .cloned()
            .collect();
        for key in &android_shown {
            self.links.insert(key.clone(), StreamLink { status: ViewerStreamStatus::Live, input_connected: true });
        }
        for key in desired {
            let (service, mailbox, grants) =
                (Arc::clone(&self.service), Arc::clone(&self.mailbox), self.ui.grant_cache.clone());
            self.streams
                .entry(key)
                .or_insert_with_key(|key| spawn_stream_session(service, mailbox, grants, &key.0, &key.1));
        }
        if let Some(link) = self.ui.selected_session.as_ref().and_then(|key| self.links.get(key)).copied() {
            self.ui.stream_status = link.status;
            self.ui.input_connected = link.input_connected;
        }
        if floating_gone {
            self.ui.floating_session = None;
        }
        if selection_gone {
            self.show_session(None);
            return;
        }
        self.present_frame();
    }

    /// Draws the selected session's newest frame. Returns whether the picture changed.
    fn present_frame(&mut self) -> bool {
        let selected = self.ui.selected_session.clone().filter(|key| self.streams.contains_key(key));
        if self.canvas.as_ref().map(|(key, _)| key) != selected.as_ref() {
            self.canvas = None;
            self.ui.frame = None;
            self.ui.frame_size = None;
            self.frame_due = true;
        }
        let Some(key) = selected else { return false };
        let Some(frame) = self.last_frames.get(&key).filter(|_| self.frame_due) else { return false };
        let (_, canvas) = self.canvas.get_or_insert_with(|| (key, Canvas::new(&self.mailbox)));
        if !canvas.present(frame) {
            return false;
        }
        self.frame_due = false;
        self.ui.frame = Some(canvas.image.clone());
        self.ui.frame_size = Some((frame.width, frame.height));
        true
    }

    /// Takes in what the stream workers posted. Returns whether anything on screen changed.
    fn apply_stream_updates(&mut self, frames: HashMap<SessionKey, LiveFrame>, stream: Vec<StreamUpdate>) -> bool {
        // A stopped worker's last messages can arrive after its session closed.
        let blank = StreamLink { status: ViewerStreamStatus::Connecting, input_connected: false };
        let mut changed = false;
        for (key, frame) in frames {
            if self.streams.contains_key(&key) {
                self.frame_due |= self.ui.selected_session.as_ref() == Some(&key);
                self.links.entry(key.clone()).or_insert(blank).status = ViewerStreamStatus::Live;
                self.last_frames.insert(key, frame);
                changed = true;
            }
        }
        for update in stream {
            let key = match &update {
                StreamUpdate::Status { key, .. }
                | StreamUpdate::InputConnected { key, .. }
                | StreamUpdate::Orientation { key, .. }
                | StreamUpdate::Duo { key, .. } => key.clone(),
            };
            if !self.streams.contains_key(&key) {
                continue;
            }
            let selected = self.ui.selected_session.as_ref() == Some(&key);
            match update {
                StreamUpdate::Status { status, .. } => {
                    self.links.entry(key).or_insert(blank).status = status;
                }
                StreamUpdate::InputConnected { connected, .. } => {
                    self.links.entry(key).or_insert(blank).input_connected = connected;
                }
                StreamUpdate::Orientation { orientation, .. } => {
                    if selected {
                        self.ui.screen_orientation = Some(orientation);
                    }
                    changed = true;
                }
                StreamUpdate::Duo { state, .. } => {
                    if selected {
                        self.ui.duo = state;
                    }
                    changed = true;
                }
            }
        }
        let Some(link) = self.ui.selected_session.as_ref().and_then(|key| self.links.get(key)).copied() else {
            return changed;
        };
        let before = (self.ui.stream_status, self.ui.input_connected);
        (self.ui.stream_status, self.ui.input_connected) = (link.status, link.input_connected);
        before != (link.status, link.input_connected) || changed
    }
}

/// Helper update notices derived from a service state for the feature UI.
fn tool_update_notices(state: &DeviceServiceState) -> Vec<ToolUpdateNotice> {
    use aiden_devices::shared::device_ssh_hosts::{previous_tool_version, tool_needs_update};
    let mut out = Vec::new();
    for host in &state.hosts {
        let Some(tools) = &host.tools else { continue };
        for (id, tool, permission_granted) in
            [("hub", &tools.hub, state.consent.streaming), ("agent", &tools.agent, state.consent.agent_access)]
        {
            if tool_needs_update(Some(tool)) {
                out.push(ToolUpdateNotice {
                    tool: id.to_owned(),
                    current_version: previous_tool_version(tool),
                    target_version: tool.required_version.clone(),
                    permission_granted,
                });
            }
        }
    }
    out
}

/// The key that types `ch` on a US keyboard, and whether it needs Shift.
fn key_for_char(ch: char) -> Option<(String, bool)> {
    const NAMED: [(&str, char, char); 12] = [
        ("Minus", '-', '_'),
        ("Equal", '=', '+'),
        ("BracketLeft", '[', '{'),
        ("BracketRight", ']', '}'),
        ("Backslash", '\\', '|'),
        ("Semicolon", ';', ':'),
        ("Quote", '\'', '"'),
        ("Backquote", '`', '~'),
        ("Comma", ',', '<'),
        ("Period", '.', '>'),
        ("Slash", '/', '?'),
        ("Space", ' ', ' '),
    ];
    if ch.is_ascii_alphabetic() {
        return Some((format!("Key{}", ch.to_ascii_uppercase()), ch.is_ascii_uppercase()));
    }
    if ch.is_ascii_digit() {
        return Some((format!("Digit{ch}"), false));
    }
    if let Some(digit) = ")!@#$%^&*(".find(ch) {
        return Some((format!("Digit{digit}"), true));
    }
    let (code, plain, _) = NAMED.iter().find(|(_, plain, shifted)| ch == *plain || ch == *shifted)?;
    Some(((*code).to_owned(), ch != *plain))
}

/// The HID packets for one key press: `text:<typed>` for characters, else a `KeyboardEvent.code`.
/// Characters a US keyboard has no key for are skipped, as `hidUsageForCode` does.
fn key_packets(code: &str) -> Vec<Vec<u8>> {
    let keys = match code.strip_prefix("text:") {
        Some(typed) => typed.chars().filter_map(key_for_char).collect(),
        None => vec![(code.to_owned(), false)],
    };
    let shift = hid_usage_for_code("ShiftLeft").map_or(0, u32::from);
    let mut packets = Vec::new();
    for (code, shifted) in keys {
        let Some(usage) = hid_usage_for_code(&code).map(u32::from) else { continue };
        packets.extend(shifted.then(|| ios_key_packet("down", shift)));
        packets.push(ios_key_packet("down", usage));
        packets.push(ios_key_packet("up", usage));
        packets.extend(shifted.then(|| ios_key_packet("up", shift)));
    }
    packets
}

/// What a session's two workers share.
struct StreamWorker {
    service: Arc<Mutex<DeviceService>>,
    mailbox: Arc<Mailbox>,
    key: SessionKey,
    stop: Arc<AtomicBool>,
    /// Cached stream grants, shared with the UI and the feed workers.
    grants: DeviceGrantCache,
    /// Clockwise quarter turns that show the raw framebuffer the way the simulator is held.
    rotation: std::sync::atomic::AtomicI32,
}

/// Why a stream connection ended.
enum StreamEnd {
    /// The connection dropped or could not be opened: it is tried again.
    Lost,
    /// The grant was refused; the next try asks for a new one.
    Refused,
}

impl StreamWorker {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.mailbox.closing.load(Ordering::SeqCst)
    }

    fn post(&self, change: impl FnOnce(&mut Updates, SessionKey)) {
        if !self.stopped() {
            self.mailbox.post(|updates| change(updates, self.key.clone()));
        }
    }

    fn post_status(&self, status: ViewerStreamStatus) {
        self.post(|updates, key| updates.stream.push(StreamUpdate::Status { key, status }));
    }

    fn post_input(&self, connected: bool) {
        self.post(|updates, key| updates.stream.push(StreamUpdate::InputConnected { key, connected }));
    }

    /// Waits before the next connection, looking at `stop` often enough to end promptly.
    fn pause(&self) {
        let step = Duration::from_millis(100);
        let mut left = STREAM_RETRY_DELAY;
        while !left.is_zero() && !self.stopped() {
            std::thread::park_timeout(step);
            left = left.saturating_sub(step);
        }
    }

    /// A URL on the loopback proxy with a cached or fresh grant; `None` while streaming is off.
    fn url(&self, path: &str, websocket: bool) -> Option<String> {
        let now = SystemClock::new().now_ms();
        let service = Arc::clone(&self.service);
        let grant = self
            .grants
            .get_or_mint(now, || service.lock().unwrap_or_else(PoisonError::into_inner).stream_grant())
            .ok()?;
        Some(device_hub_url(&grant.origin, &grant.token, &self.key.0, path, websocket))
    }

    /// Shows the MJPEG compatibility stream until the session closes.
    fn run_video(&self) {
        let mut shown = false;
        while !self.stopped() {
            let status = match self.read_video(&mut shown) {
                StreamEnd::Refused => ViewerStreamStatus::Offline,
                StreamEnd::Lost if shown => ViewerStreamStatus::Reconnecting,
                StreamEnd::Lost => ViewerStreamStatus::Connecting,
            };
            self.post_status(status);
            self.pause();
        }
    }

    fn read_video(&self, shown: &mut bool) -> StreamEnd {
        let path = format!("/vendor/serve-sim/helper/{}/stream.mjpeg", self.key.1);
        let Some(url) = self.url(&path, false) else { return StreamEnd::Lost };
        let Ok(mut conn) = StreamHttpConnection::open(&url, Duration::from_secs(5)) else { return StreamEnd::Lost };
        if conn.status != 200 {
            let refused = conn.status == 401 || conn.status == 403;
            conn.close();
            if refused {
                self.grants.invalidate();
                return StreamEnd::Refused;
            }
            return StreamEnd::Lost;
        }
        let mut parser = MjpegFrameParser::new(conn.content_type());
        let mut buf = [0u8; 64 * 1024];
        while !self.stopped() {
            // `Some(0)`: nothing arrived yet, as on a still screen.
            let Ok(Some(read)) = conn.read_body(&mut buf) else { break };
            // Only the newest whole frame matters: decoding the ones before it would fall behind.
            let Some(jpeg) = parser.push(&buf[..read]).pop() else { continue };
            let Ok(frame) = decode_jpeg_frame(&jpeg) else { continue };
            let frame = match self.rotation.load(Ordering::SeqCst) {
                0 => frame,
                turned => frame.rotated(turned),
            };
            *shown = true;
            let frame = LiveFrame { width: frame.width, height: frame.height, rgba: frame.rgba.into() };
            self.post(|updates, key| {
                // A frame means the stream is live, whatever was said before it.
                updates.stream.retain(|u| !matches!(u, StreamUpdate::Status { key: of, .. } if *of == key));
                updates.frames.insert(key, frame);
            });
        }
        conn.close();
        StreamEnd::Lost
    }

    /// Sends touches and keys over the proxy's WebSocket until the session closes.
    fn run_input(&self, input: &Receiver<StreamInput>) {
        while !self.stopped() {
            self.send_input(input);
            self.post_input(false);
            self.pause();
        }
    }

    fn send_input(&self, input: &Receiver<StreamInput>) {
        let path = format!("/vendor/serve-sim/helper/ws?device={}", self.key.1);
        let Some(url) = self.url(&path, true) else { return };
        let Ok(mut client) = WsClient::connect(&url, Duration::from_secs(5)) else { return };
        // Touches made while there was no connection are dropped, not replayed later.
        while input.try_recv().is_ok() {}
        if client.send_binary(&ios_hardware_keyboard_packet(false)).is_ok() {
            self.post_input(true);
            while !self.stopped() {
                let sent =
                    input.try_iter().flat_map(|command| self.packets(command)).all(|p| client.send_binary(&p).is_ok());
                if !sent || !self.read_input_socket(&mut client) {
                    break;
                }
            }
            let _ignored = client.send_close();
        }
        client.close();
    }

    /// Reads one message from the input socket. `false` when the connection ended.
    fn read_input_socket(&self, client: &mut WsClient) -> bool {
        match client.read_message(Duration::from_millis(20)) {
            Ok(Some(WsMessage::Binary(bytes))) => {
                if let Some(config) = parse_ios_screen_config(&bytes) {
                    let rotation = ios_display_rotation(&config);
                    self.rotation.store(rotation, Ordering::SeqCst);
                    let orientation = displayed_ax_screen(ios_screen_size(&config), rotation)
                        .map(|screen| screen.orientation)
                        .or_else(|| DeviceOrientationValue::parse(&config.2));
                    if let Some(orientation) = orientation {
                        self.post(|updates, key| updates.stream.push(StreamUpdate::Orientation { key, orientation }));
                    }
                } else if bytes.first() == Some(&IOS_TAG_CONTROL_REPLY)
                    && let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&bytes[1..])
                {
                    let ok = payload.get("ok").and_then(serde_json::Value::as_bool).unwrap_or(false);
                    let error = payload
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| (!ok).then(|| "Device control failed. Its position is unknown.".to_owned()));
                    let state = aiden_devices::client::DuoControlState { pending: false, requested: None, error };
                    self.post(|updates, key| updates.stream.push(StreamUpdate::Duo { key, state }));
                }
                true
            }
            Ok(Some(WsMessage::Ping(payload))) => client.send_pong(&payload).is_ok(),
            Ok(Some(WsMessage::Close { .. })) | Err(_) => false,
            Ok(_) => true,
        }
    }

    fn packets(&self, command: StreamInput) -> Vec<Vec<u8>> {
        match command {
            StreamInput::Pointer { phase, x, y, second } => {
                // serve-sim takes touches in the raw portrait framebuffer's space.
                let rotation = self.rotation.load(Ordering::SeqCst);
                let (x, y) = ios_raw_point((x, y), rotation);
                vec![match second {
                    Some(second) => ios_multi_touch_packet(&phase, (x, y), ios_raw_point(second, rotation)),
                    None => ios_touch_packet(&phase, x, y),
                }]
            }
            StreamInput::Key { code } => key_packets(&code),
            StreamInput::KeyEvent { code, phase } => hid_usage_for_code(&code)
                .map(|usage| vec![ios_key_packet(&phase, u32::from(usage))])
                .unwrap_or_default(),
            StreamInput::Duo { request_id, command } => vec![tagged_json(
                IOS_MSG_DUO_CONTROL,
                &serde_json::json!({ "requestId": request_id, "command": duo_command_json(command) }),
            )],
        }
    }
}

fn duo_pose_str(pose: aiden_devices::client::DuoPose) -> &'static str {
    use aiden_devices::client::DuoPose;
    match pose {
        DuoPose::Closed => "closed",
        DuoPose::Book => "book",
        DuoPose::Open => "open",
        DuoPose::Laptop => "laptop",
        DuoPose::Tent => "tent",
    }
}

fn duo_command_json(command: DuoCommand) -> serde_json::Value {
    use serde_json::json;
    let orientation = |value: DeviceOrientationValue| match value {
        DeviceOrientationValue::Portrait => "portrait",
        DeviceOrientationValue::LandscapeLeft => "landscape_left",
        DeviceOrientationValue::PortraitUpsideDown => "portrait_upside_down",
        DeviceOrientationValue::LandscapeRight => "landscape_right",
    };
    match command {
        DuoCommand::Angle(value) => json!({ "control": "angle", "value": value }),
        DuoCommand::Pose(pose) => json!({ "control": "pose", "value": duo_pose_str(pose) }),
        DuoCommand::Table(value) => json!({ "control": "table", "value": value }),
        DuoCommand::Physical(face_up) => {
            json!({ "control": "physical", "value": if face_up { "faceup" } else { "facedown" } })
        }
        DuoCommand::Orientation(value) => json!({ "control": "orientation", "value": orientation(value) }),
    }
}

fn spawn_stream_session(
    service: Arc<Mutex<DeviceService>>,
    mailbox: Arc<Mailbox>,
    grants: DeviceGrantCache,
    host_id: &str,
    device_id: &str,
) -> StreamSession {
    let stop = Arc::new(AtomicBool::new(false));
    let (input, commands) = std::sync::mpsc::channel::<StreamInput>();
    let worker = Arc::new(StreamWorker {
        service,
        mailbox,
        key: (host_id.to_owned(), device_id.to_owned()),
        stop: Arc::clone(&stop),
        grants,
        rotation: std::sync::atomic::AtomicI32::new(0),
    });
    let video = Arc::clone(&worker);
    std::thread::spawn(move || video.run_video());
    std::thread::spawn(move || worker.run_input(&commands));
    StreamSession { stop, input }
}

impl DesktopDevicesState {
    /// Follows an iOS clipboard write with a paced Cmd+V on the input socket.
    fn press_paste(&self, key: &SessionKey, bytes: usize) {
        let input = self.streams.get(key).map(|stream| stream.input.clone());
        std::thread::spawn(move || {
            let send_key = input.map(|input| {
                move |code: &str, phase: &str| {
                    let _ignored = input.send(StreamInput::KeyEvent { code: code.to_owned(), phase: phase.to_owned() });
                }
            });
            #[allow(
                clippy::disallowed_methods,
                reason = "paces the iOS paste Cmd+V key events on a dedicated worker thread"
            )]
            let wait = |ms: u64| std::thread::sleep(Duration::from_millis(ms));
            let _ignored =
                paste_host_clipboard_to_device(DevicePlatform::Ios, || Ok::<usize, String>(bytes), send_key, wait);
        });
    }
}

impl Drop for DesktopDevicesState {
    /// App quit: the hub, the agent daemon, SSH tunnels and recorders end with the app.
    fn drop(&mut self) {
        self.mailbox.closing.store(true, Ordering::SeqCst);
        self.stop_feeds();
        for (_, stream) in self.streams.drain() {
            stream.stop.store(true, Ordering::SeqCst);
        }
        self.jobs = None;
        unregister_shared_device_service(&self.service);
        let clock = SystemClock::new();
        let started = clock.monotonic();
        let (stopped, wait) = std::sync::mpsc::channel();
        let service = Arc::clone(&self.service);
        std::thread::spawn(move || {
            service.lock().unwrap_or_else(PoisonError::into_inner).stop();
            let _ignored = stopped.send(());
        });
        // Recordings stop on their own thread within the same budget, however long its job takes.
        let recorders = self.feature_jobs.take().map(|jobs| {
            let (stopped, wait) = std::sync::mpsc::channel();
            let _ignored = jobs.send(Box::new(move |host: &mut FeatureHost| {
                host.features.stop();
                let _ignored = stopped.send(());
                None
            }));
            wait
        });
        let left = || QUIT_TIMEOUT.saturating_sub(clock.monotonic().saturating_sub(started));
        let service_stopped = wait.recv_timeout(left()).is_ok();
        let recorders_stopped = recorders.as_ref().is_none_or(|wait| wait.recv_timeout(left()).is_ok());
        if !(service_stopped && recorders_stopped) {
            self.host.interrupt();
            let _ = aiden_devices::local_device_host::terminate_running_device_commands();
        }
        // The command a recorder waited behind has ended now, so its own stop can still run.
        if let Some(wait) = recorders.filter(|_| !recorders_stopped) {
            let _ignored = wait.recv_timeout(RECORDER_STOP_GRACE);
        }
    }
}

/// Tracks whether the native scroll-end notification reached the trackpad pinch owner.
struct DesktopTrackpadSink {
    channels: Vec<String>,
}

impl TrackpadInputSink for DesktopTrackpadSink {
    fn send(&mut self, channel: &str) {
        self.channels.push(channel.to_owned());
    }

    fn is_destroyed(&self) -> bool {
        false
    }
}

/// Spawns one SSE feed worker (foreground app or event log/logcat) through the loopback proxy.
#[allow(clippy::too_many_arguments)]
fn spawn_feed_worker(
    service: Arc<Mutex<DeviceService>>,
    grants: DeviceGrantCache,
    mailbox: Arc<Mailbox>,
    stop: Arc<AtomicBool>,
    key: SessionKey,
    event_log: bool,
    platform: DevicePlatform,
    package: Option<String>,
) {
    std::thread::spawn(move || {
        let stopped = || stop.load(Ordering::SeqCst) || mailbox.closing.load(Ordering::SeqCst);
        while !stopped() {
            let now = SystemClock::new().now_ms();
            let mint_service = Arc::clone(&service);
            let Ok(grant) =
                grants.get_or_mint(now, || mint_service.lock().unwrap_or_else(PoisonError::into_inner).stream_grant())
            else {
                std::thread::park_timeout(STREAM_RETRY_DELAY);
                continue;
            };
            let url = if event_log {
                device_event_feed_url(&grant, &key.0, platform, &key.1, package.as_deref())
            } else {
                foreground_feed_url(&grant, &key.0, &key.1)
            };
            let Ok(mut conn) = StreamHttpConnection::open(&url, Duration::from_secs(5)) else {
                std::thread::park_timeout(STREAM_RETRY_DELAY);
                continue;
            };
            if conn.status == 401 || conn.status == 403 {
                grants.invalidate();
                conn.close();
                std::thread::park_timeout(STREAM_RETRY_DELAY);
                continue;
            }
            if conn.status != 200 {
                let failed = conn.status != 204;
                conn.close();
                mailbox.post(|updates| updates.feed_ended.push((key.clone(), event_log, failed)));
                return;
            }
            let mut buf = [0u8; 16 * 1024];
            while !stopped() {
                match conn.read_body(&mut buf) {
                    Ok(Some(0)) => std::thread::park_timeout(Duration::from_millis(20)),
                    Ok(Some(read)) => {
                        if read > 0 {
                            let chunk = buf[..read].to_vec();
                            let chunk_key = key.clone();
                            mailbox.post(move |updates| {
                                if event_log {
                                    updates.event_log.push((chunk_key, chunk));
                                } else {
                                    updates.foreground.push((chunk_key, chunk));
                                }
                            });
                        } else {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        mailbox.post(|updates| updates.feed_ended.push((key.clone(), event_log, true)));
                        break;
                    }
                }
            }
            conn.close();
            if !stopped() {
                std::thread::park_timeout(STREAM_RETRY_DELAY);
            }
        }
    });
}

/// Applies what the device threads finished since the last frame. Returns whether anything changed.
pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let updates = app.devices.mailbox.take();
    let mut changed = updates.snapshot.is_some()
        || !updates.done.is_empty()
        || updates.decoded
        || !updates.foreground.is_empty()
        || !updates.event_log.is_empty()
        || !updates.feed_ended.is_empty()
        || updates.recordings.is_some();
    if let Some(snapshot) = updates.snapshot {
        app.devices.apply_snapshot(snapshot);
    }
    for completion in updates.done {
        completion(app, tx);
    }
    changed |= app.devices.apply_stream_updates(updates.frames, updates.stream);
    let deleted = Arc::clone(&app.services.deleted_chats);
    app.devices.close_deleted_chats(|chat_id| deleted.is_deleted(chat_id));
    app.devices.tab_visible = app.environment_ui.tools_open
        && app.environment_ui.active_tab == crate::environment_ui::EnvironmentTab::Devices;

    // The shown device changed: forget its controls, logs and overlays and read its settings.
    let shown = app.devices.current_shown_device();
    if shown != app.devices.shown_device {
        app.devices.stop_feeds();
        app.devices.shown_device = shown.clone();
        app.devices.ui.reset_device();
        app.devices.ax_elements.clear();
        app.devices.ax_in_flight = false;
        app.devices.ax_next_poll_ms = shown.as_ref().map(|_| 0);
        app.devices.fold_controller.dispose();
        app.devices.fold_controller = AndroidFoldController::default();
        app.devices.fold_watching = None;
        app.devices.ui.android_fold = AndroidFoldSnapshot::default();
        app.devices.event_log.clear();
        changed = true;
        if shown.is_some() {
            read_device_settings(app, tx);
        }
    }
    app.devices.maybe_read_android_fold();

    // SSE chunks for the selected device.
    let selected = app.devices.ui.selected_session.clone();
    for (key, chunk) in updates.foreground {
        if selected.as_ref() == Some(&key) {
            ingest_foreground_chunk(&mut app.devices.ui, &chunk);
            changed = true;
        }
    }
    for (key, chunk) in updates.event_log {
        if selected.as_ref() == Some(&key) {
            if let Some(feed) = &mut app.devices.ui.log.feed {
                let list = feed.push(&chunk);
                apply_event_feed_updates(&mut app.devices.ui, list);
            }
            changed = true;
        }
    }
    for (key, is_event, failed) in updates.feed_ended {
        if selected.as_ref() == Some(&key) && is_event {
            if let Some(feed) = &mut app.devices.ui.log.feed
                && let Some(update) = feed.closed(failed)
            {
                apply_event_feed_updates(&mut app.devices.ui, [update]);
            }
            changed = true;
        }
    }
    app.devices.event_log = app
        .devices
        .ui
        .log
        .buffer
        .entries()
        .iter()
        .map(|entry| if entry.summary.is_empty() { entry.kind.clone() } else { entry.summary.clone() })
        .collect();

    // Recordings: keep the UI list current, and hand finished ones over.
    if let Some(recordings) = updates.recordings {
        app.devices.recordings = recordings;
    }
    let recordings = app.devices.recordings.clone();
    if recordings != app.devices.ui.recordings {
        app.devices.ui.recordings = recordings.clone();
        changed = true;
    }
    let running: Vec<&DeviceRecordingInfo> = recordings
        .iter()
        .filter(|info| matches!(info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping))
        .collect();
    let is_recording = !running.is_empty();
    if app.devices.ui.recording != is_recording {
        app.devices.ui.recording = is_recording;
        changed = true;
    }
    app.devices.ui.recording_started_ms = running.first().map(|info| info.started_at);
    app.devices.active_recording_id = running.first().map(|info| info.id.clone());
    if let Some(active) = running.first() {
        let elapsed = app.now().saturating_sub(active.started_at).max(0);
        app.devices.recording_elapsed_secs = u32::try_from(elapsed / 1000).ok().or(Some(0));
        tx.wake_after(Duration::from_millis(500));
    } else {
        app.devices.recording_elapsed_secs = None;
    }
    let finished: Vec<DeviceRecordingInfo> = recordings
        .into_iter()
        .filter(|info| {
            matches!(info.status, DeviceRecordingStatus::Ready | DeviceRecordingStatus::Failed)
                && app.devices.handled_recordings.insert(info.id.clone())
        })
        .collect();
    for info in finished {
        changed = true;
        on_feature_recording_finished(app, info, tx);
    }

    // AX overlay: poll `ax_tree` every 2 s on iOS and 3 s on Android.
    let now = app.now();
    app.devices.poll_ax(now);

    // Trackpad pinch deadline and the native scroll-end notification.
    changed |= poll_pinch(app, tx);

    // Keep the mini-player's chat area current for drag/resize placement.
    if matches!(app.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. }) {
        let (window_w, window_h) = app.viewport();
        let panel_w = if app.environment_ui.tools_open {
            let layout = crate::environment_ui::resolve_panel_layout(
                app.environment_ui.width,
                app.environment_container_width(),
            );
            if layout.inline { layout.width } else { layout.width + crate::environment_ui::PANEL_EDGE_GUTTER }
        } else {
            0.0
        };
        let chat_w = (app.environment_container_width() - panel_w).max(0.0);
        let chat_x = window_w - app.environment_container_width();
        let source_width = floating_device_kind(app).map(|kind| {
            let live = app.devices.ui.selected_session == app.devices.ui.floating_session;
            let shown = app.devices.ui.frame_size.filter(|_| live).map(|(w, h)| (f64::from(w), f64::from(h)));
            aiden_devices::client::device_mini_player_source(kind, shown).width
        });
        // A sub-120pt picture (only the tiny e2e fixture) has no room for the header controls
        // beside the resize grips; it falls back to the computed rect.
        app.devices.ui.mini_player_area = source_width.is_none_or(|width| width >= 120.0).then_some([
            f64::from(chat_x),
            f64::from(aiden_shell::look::HEADER_BAND),
            f64::from(chat_w),
            f64::from((window_h - aiden_shell::look::HEADER_BAND).max(0.0)),
        ]);
    }

    app.devices.sync_feeds();
    app.devices.sync_streams();
    if app.devices.enabled_by_flag {
        seed_grant_cache(app);
    }
    changed |= app.devices.present_frame();
    changed
}

/// Keeps the shared stream-grant cache warm when the service is free (`acquire_viewer_grant`).
fn seed_grant_cache(app: &mut App) {
    let now = app.now();
    let mint = || {
        let mut service = app.devices.service.try_lock().map_err(|_| "The simulator is busy.".to_owned())?;
        service.stream_grant()
    };
    let _ignored = acquire_viewer_grant(&app.devices.ui, now, mint);
}

impl DesktopDevicesState {
    fn stop_feeds(&mut self) {
        if let Some((_, stop)) = self.foreground_feed.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some((_, _, _, stop)) = self.event_feed.take() {
            stop.store(true, Ordering::SeqCst);
        }
        self.ui.log.feed = None;
    }

    /// Opens or closes the foreground and event-log feeds for what is on screen.
    fn sync_feeds(&mut self) {
        let visible = self.tab_visible;
        let platform_of = |state: Option<&DeviceServiceState>, key: &SessionKey| {
            state
                .and_then(|state| state.devices.iter().find(|d| d.host_id == key.0 && d.id == key.1))
                .map(|d| d.platform)
        };
        let selected = self.ui.selected_session.clone();
        let selected_platform = selected.as_ref().and_then(|key| platform_of(self.service_state.as_ref(), key));

        // Foreground app: serve-sim's appstate SSE for an iOS simulator on screen.
        let fg_desired = visible.then_some(selected.clone()).flatten().filter(|_| {
            selected_platform == Some(DevicePlatform::Ios)
                && self.service_state.as_ref().is_some_and(|s| s.consent.streaming)
        });
        let same_fg = match (&self.foreground_feed, &fg_desired) {
            (Some((key, _)), Some(desired)) => key == desired,
            (None, None) => true,
            _ => false,
        };
        if !same_fg {
            if let Some((_, stop)) = self.foreground_feed.take() {
                stop.store(true, Ordering::SeqCst);
            }
            self.ui.foreground_feed = Default::default();
            self.ui.foreground_app = None;
            if let Some(key) = fg_desired {
                let stop = Arc::new(AtomicBool::new(false));
                spawn_feed_worker(
                    Arc::clone(&self.service),
                    self.ui.grant_cache.clone(),
                    Arc::clone(&self.mailbox),
                    Arc::clone(&stop),
                    key.clone(),
                    false,
                    DevicePlatform::Ios,
                    None,
                );
                self.foreground_feed = Some((key, stop));
            }
        }

        // Event log / logcat: only while the log section is open on screen.
        let package = if selected_platform == Some(DevicePlatform::Android) {
            self.ui.log.only_app.clone().or_else(|| self.ui.foreground_app.clone())
        } else {
            None
        };
        let event_desired = if visible && self.ui.log_open { selected.clone().zip(selected_platform) } else { None };
        let same_event = match (&self.event_feed, &event_desired) {
            (Some((key, platform, saved_package, _)), Some((desired, wanted_platform))) => {
                key == desired && platform == wanted_platform && saved_package == &package && self.ui.log.feed.is_some()
            }
            (None, None) => true,
            _ => false,
        };
        if !same_event {
            if let Some((_, _, _, stop)) = self.event_feed.take() {
                stop.store(true, Ordering::SeqCst);
            }
            self.ui.log.feed = None;
            if let Some((key, platform)) = event_desired {
                let stop = Arc::new(AtomicBool::new(false));
                spawn_feed_worker(
                    Arc::clone(&self.service),
                    self.ui.grant_cache.clone(),
                    Arc::clone(&self.mailbox),
                    Arc::clone(&stop),
                    key.clone(),
                    true,
                    platform,
                    package.clone(),
                );
                self.ui.log.feed = Some(DeviceEventFeed::new(platform));
                self.event_feed = Some((key, platform, package, stop));
            }
        }
    }

    /// Reads the accessibility tree while the overlay is on: again a while after each read on this
    /// Mac, and once per refresh from a paired Mac (`DeviceAxOverlay`'s `poll`).
    fn poll_ax(&mut self, now: i64) {
        if !self.ui.ax_overlay_enabled {
            self.ax_next_poll_ms = None;
            self.ax_in_flight = false;
            return;
        }
        let Some(key) = self.current_shown_device() else { return };
        let Some(platform) = self
            .service_state
            .as_ref()
            .and_then(|state| state.devices.iter().find(|d| d.host_id == key.0 && d.id == key.1).map(|d| d.platform))
        else {
            return;
        };
        if self.ax_in_flight || self.ax_next_poll_ms.is_some_and(|at| now < at) {
            return;
        }
        let interval_ms: u32 = if platform == DevicePlatform::Android { 3_000 } else { 2_000 };
        let repeats = key.0 == LOCAL_DEVICE_HOST_ID;
        self.ax_in_flight = true;
        self.ax_next_poll_ms = Some(i64::MAX);
        if self.ui.ax_status.is_none() {
            self.ui.ax_status = Some(AxOverlayStatus { loading: true, count: 0, error: None });
        }
        let target = key.clone();
        let target_job = target.clone();
        self.run(
            move |service| service.ax_tree(&target_job.0, &target_job.1),
            move |app, tree, tx| {
                app.devices.ax_in_flight = false;
                if !app.devices.ui.ax_overlay_enabled {
                    return;
                }
                if app.devices.current_shown_device().as_ref() != Some(&target) {
                    return;
                }
                if repeats {
                    app.devices.ax_next_poll_ms = Some(app.now() + i64::from(interval_ms));
                    tx.wake_after(Duration::from_millis(u64::from(interval_ms)));
                }
                match tree {
                    Ok(tree) => {
                        let error = tree.errors.first().cloned();
                        app.devices.ui.ax_root = tree.root;
                        app.devices.ui.ax_status =
                            Some(AxOverlayStatus { loading: false, count: tree.elements.len(), error });
                        app.devices.ax_elements = tree.elements;
                    }
                    Err(error) => {
                        app.devices.ax_elements.clear();
                        app.devices.ui.ax_status =
                            Some(AxOverlayStatus { loading: false, count: 0, error: Some(error) });
                    }
                }
            },
        );
    }

    /// Re-opens the selected stream after a refusal or stop.
    pub fn reconnect_stream(&mut self) {
        self.ui.grant_cache.invalidate();
        if let Some(key) = self.ui.selected_session.clone() {
            if let Some(stream) = self.streams.remove(&key) {
                stream.stop.store(true, Ordering::SeqCst);
            }
            self.links.remove(&key);
            self.last_frames.remove(&key);
            self.ui.stream_status = ViewerStreamStatus::Connecting;
            self.ui.input_connected = false;
            self.ui.frame = None;
            self.ui.frame_size = None;
            self.sync_streams();
        }
    }

    /// Reads an Android emulator's fold posture through its controller and keeps it retried.
    fn maybe_read_android_fold(&mut self) {
        let Some(key) = self.ui.selected_session.clone() else { return };
        let platform = self
            .service_state
            .as_ref()
            .and_then(|state| state.devices.iter().find(|d| d.host_id == key.0 && d.id == key.1).map(|d| d.platform));
        if platform != Some(DevicePlatform::Android) {
            return;
        }
        let now = (self.proxy_now_ms)();
        if self.fold_watching.as_ref() != Some(&key) {
            self.fold_watching = Some(key.clone());
            if let Some(id) = self.fold_controller.watch() {
                self.queue_fold_read(&key, id);
            }
        } else if let Some(id) = self.fold_controller.poll(now) {
            self.queue_fold_read(&key, id);
        }
        let snapshot = self.fold_controller.snapshot().clone();
        if snapshot != self.ui.android_fold {
            self.ui.android_fold = snapshot;
        }
    }

    fn queue_fold_read(&mut self, key: &SessionKey, id: u64) {
        let (host_id, device_id) = (key.0.clone(), key.1.clone());
        self.run(
            move |service| {
                let grant = service.stream_grant()?;
                let url = android_fold_url(&grant, &host_id, &device_id);
                let response = service.ports.fetch.fetch("GET", &url, None, 5_000)?;
                let payload = response.json();
                read_android_fold_response(response.status, payload.as_ref())
            },
            move |app, result, _tx| {
                let now = (app.devices.proxy_now_ms)();
                app.devices.fold_controller.finish_read(id, result, now);
                app.devices.ui.android_fold = app.devices.fold_controller.snapshot().clone();
            },
        );
    }
}

/// The trackpad pinch's idle deadline ends it, announcing the native scroll end first.
fn poll_pinch(app: &mut App, tx: &mut Tx) -> bool {
    if !app.devices.ui.pinch.active() {
        return false;
    }
    let now = app.now();
    let mut sent: Vec<(aiden_devices::client::MultiTouchPhase, aiden_devices::client::TouchPair)> = Vec::new();
    let ended = {
        let ui = &mut app.devices.ui;
        ui.pinch.poll(now, &mut |phase, pair| sent.push((phase, pair)))
    };
    if !ended {
        return false;
    }
    let mut sink = DesktopTrackpadSink { channels: Vec::new() };
    handle_trackpad_input_event(&mut sink, "gestureScrollEnd");
    if sink.channels.is_empty() {
        return false;
    }
    app.devices.ui.touch_dots.clear();
    if let Some(key) = app.devices.ui.selected_session.clone() {
        for (phase, [first, second]) in sent {
            app.on_device_command(
                DevicesCommand::ViewerPointer {
                    host_id: key.0.clone(),
                    device_id: key.1.clone(),
                    phase: phase.as_str().to_owned(),
                    x: first.0,
                    y: first.1,
                    second: Some(second),
                },
                tx,
            );
        }
    }
    true
}

/// A finished recording is offered for save (or reported as failed) through the feature IPC.
fn on_feature_recording_finished(app: &mut App, info: DeviceRecordingInfo, tx: &mut Tx) {
    if info.status == DeviceRecordingStatus::Failed {
        app.toast_error_now(info.error.as_deref().unwrap_or("The recording failed."), None);
        let id = info.id.clone();
        app.devices.feature_ipc("devices:recording-discard", serde_json::json!({ "id": id }), None, |_, _, _| {});
        return;
    }
    if info.reason == Some(DeviceRecordingStopReason::MaxDuration) {
        let minutes = (info.ends_by - info.started_at + 30_000) / 60_000;
        let stopped = format!("The recording stopped at {minutes} minutes.");
        app.toast_now(aiden_ui::toast::ToastKind::Normal, &stopped, None);
    }
    let name = app.device_capture_name(&info.host_id, &info.device_id, info.started_at, "mp4");
    let id = info.id.clone();
    save_capture(name, "mp4", tx, move |app, path| {
        let chosen = path.as_ref().map(|p| p.to_string_lossy().into_owned());
        let arg = serde_json::json!({ "id": id });
        app.devices.feature_ipc("devices:recording-save", arg, chosen, |app, saved, _tx| {
            app.device_capture_settled(saved);
        });
    });
}

/// The production [`DeviceIpcService`] over a worker's `&mut DeviceService`.
struct WorkerIpcService<'a> {
    service: &'a mut DeviceService,
    sender: Option<DeviceIpcSender>,
}

impl DeviceIpcService for WorkerIpcService<'_> {
    fn subscribe_document(&mut self, _document_id: u64, sender: DeviceIpcSender) {
        self.sender = Some(sender);
    }

    fn unsubscribe_document(&mut self, _document_id: u64) {
        self.sender = None;
    }

    fn load(&mut self) -> Result<DeviceServiceState, String> {
        Ok(self.service.load().clone())
    }

    fn grant_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.service.grant_consent(kind)
    }

    fn revoke_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.service.revoke_consent(kind)
    }

    fn refresh(&mut self) -> Result<DeviceServiceState, String> {
        Ok(self.service.refresh())
    }

    fn refresh_local(&mut self) -> Result<DeviceServiceState, String> {
        Ok(self.service.refresh_local())
    }

    fn refresh_peers(&mut self) -> Result<DeviceServiceState, String> {
        Ok(self.service.refresh_peers())
    }

    fn open(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        opened_by: DeviceSessionOpenedBy,
    ) -> Result<DeviceSession, String> {
        self.service.open(chat_id, host_id, device_id, opened_by)
    }

    fn close(&mut self, chat_id: &str, host_id: &str, device_id: &str, shutdown: bool) -> Result<(), String> {
        self.service.close(chat_id, host_id, device_id, shutdown)
    }

    fn action(&mut self, input: DeviceActionInput) -> Result<DeviceSettings, String> {
        self.service.action(input)
    }

    fn settings(&mut self, host_id: &str, device_id: &str) -> Result<DeviceSettings, String> {
        self.service.settings(host_id, device_id)
    }

    fn screenshot(&mut self, host_id: &str, device_id: &str) -> Result<Vec<u8>, String> {
        self.service.screenshot(host_id, device_id)
    }

    fn stream_grant(&mut self) -> Result<aiden_devices::shared::DeviceStreamGrant, String> {
        self.service.stream_grant()
    }

    fn toolchain(&mut self) -> Result<aiden_devices::shared::DeviceToolchainState, String> {
        Ok(self.service.toolchain())
    }

    fn prune_tools(&mut self) -> Result<aiden_devices::shared::DeviceToolchainState, String> {
        self.service.prune_tools()
    }

    fn start_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String> {
        self.service.start_host(host_id)
    }

    fn update_tool(
        &mut self,
        host_id: &str,
        tool: aiden_devices::shared::DeviceToolId,
    ) -> Result<DeviceServiceState, String> {
        self.service.update_tool(host_id, tool)
    }

    fn inspect_tools(&mut self) -> Result<DeviceServiceState, String> {
        Ok(self.service.inspect_tools())
    }

    fn save_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceServiceState, String> {
        self.service.save_ssh_host(config)
    }

    fn remove_ssh_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String> {
        self.service.remove_ssh_host(host_id)
    }

    fn test_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceHostCheck, String> {
        Ok(self.service.test_ssh_host(&config))
    }

    fn remove_tools(&mut self) -> Result<DeviceServiceState, String> {
        self.service.remove_tools()
    }
}

fn dispatch_device_channel(
    service: &mut DeviceService,
    channel: &str,
    args: &[serde_json::Value],
) -> Result<DeviceIpcReply, String> {
    let enabled = service.enabled;
    let mut ipc = WorkerIpcService { service, sender: None };
    dispatch_device_ipc_document(enabled, true, 1, Box::new(|_, _| {}), &mut ipc, channel, args)
}

fn ipc_value(
    service: &mut DeviceService,
    channel: &str,
    args: &[serde_json::Value],
) -> Result<serde_json::Value, String> {
    match dispatch_device_channel(service, channel, args)? {
        DeviceIpcReply::Json(value) => Ok(value),
        DeviceIpcReply::Unit => Ok(serde_json::Value::Null),
        DeviceIpcReply::Bytes(_) => Err("Unexpected binary simulator reply.".to_owned()),
    }
}

fn ipc_state(
    service: &mut DeviceService,
    channel: &str,
    args: &[serde_json::Value],
) -> Result<DeviceServiceState, String> {
    let value = ipc_value(service, channel, args)?;
    serde_json::from_value(value).map_err(|e| e.to_string())
}

fn ipc_unit(service: &mut DeviceService, channel: &str, args: &[serde_json::Value]) -> Result<(), String> {
    match dispatch_device_channel(service, channel, args)? {
        DeviceIpcReply::Unit => Ok(()),
        DeviceIpcReply::Json(_) | DeviceIpcReply::Bytes(_) => Ok(()),
    }
}

impl DevicesHost for App {
    fn device_state(&self) -> Option<&DeviceServiceState> {
        self.devices.service_state.as_ref()
    }

    fn devices_ui(&self) -> &DevicesUiState {
        &self.devices.ui
    }

    fn devices_ui_mut(&mut self) -> &mut DevicesUiState {
        &mut self.devices.ui
    }

    fn devices_kit(&self) -> (Pal, Type, bool) {
        let (p, t, m) = kit(self);
        (p, t, m.reduced)
    }

    fn device_ax_nodes(&self) -> &[AxNode] {
        &self.devices.ax_elements
    }

    fn device_tools_connected(&self) -> bool {
        true
    }

    fn on_device_action(&mut self, revision: u64, input: DeviceActionInput, _tx: &mut Tx) {
        let (host_id, device_id) = (input.host_id.clone(), input.device_id.clone());
        let args = match serde_json::to_value(&input) {
            Ok(value) => vec![value],
            Err(error) => {
                let _ = finish_device_action(
                    self.devices_ui_mut(),
                    revision,
                    Err(format!("The simulator action could not be sent: {error}")),
                );
                return;
            }
        };
        self.devices.run(
            move |service| {
                let value = ipc_value(service, "devices:action", &args)?;
                aiden_devices::shared::parse_device_settings(&value)
                    .ok_or_else(|| "The simulator returned invalid settings.".to_owned())
            },
            move |app, result, tx| {
                let settled = finish_device_action(&mut app.devices.ui, revision, result);
                if let aiden_devices::client::DeviceActionSettled::Reread(next) = settled {
                    app.on_device_settings_read(next, &host_id, &device_id, tx);
                }
            },
        );
    }

    fn on_device_settings_read(&mut self, revision: u64, host_id: &str, device_id: &str, tx: &mut Tx) {
        let args = vec![serde_json::json!({ "hostId": host_id, "deviceId": device_id })];
        self.devices.run(
            move |service| {
                let value = ipc_value(service, "devices:settings", &args)?;
                aiden_devices::shared::parse_device_settings(&value)
                    .ok_or_else(|| "The simulator returned invalid settings.".to_owned())
            },
            move |app, result, _tx| app.devices.ui.controls.finish_read(revision, result),
        );
        let _ = tx;
    }

    fn on_duo_commands(&mut self, commands: &[DuoCommand], tx: &mut Tx) {
        static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
        let Some(key) = self.devices.ui.selected_session.clone() else {
            self.devices.ui.duo = aiden_devices::client::DuoControlState {
                pending: false,
                requested: None,
                error: Some("Device is disconnected.".to_owned()),
            };
            return;
        };
        let Some(stream) = self.devices.streams.get(&key) else {
            self.devices.ui.duo = aiden_devices::client::DuoControlState {
                pending: false,
                requested: None,
                error: Some("Device is disconnected.".to_owned()),
            };
            return;
        };
        for command in commands {
            let request_id = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
            let _ignored = stream.input.send(StreamInput::Duo { request_id, command: *command });
        }
        self.devices.ui.duo =
            aiden_devices::client::DuoControlState { pending: true, requested: commands.last().copied(), error: None };
        let _ = tx;
    }

    fn on_device_log_app_change(&mut self, tx: &mut Tx) {
        // Stop the open logcat feed now; `sync_feeds` reopens it with the new package filter.
        if let Some((_, _, _, stop)) = self.devices.event_feed.take() {
            stop.store(true, Ordering::SeqCst);
        }
        self.devices.ui.log.feed = None;
        tx.wake_after(Duration::from_millis(1));
    }

    fn on_device_ax_refresh(&mut self, tx: &mut Tx) {
        self.devices.ax_next_poll_ms = Some(0);
        let now = self.now();
        self.devices.poll_ax(now);
        tx.wake_after(Duration::from_millis(1));
    }

    fn on_viewer_mode_change(&mut self, mode: aiden_feature_devices::ViewerMode, _tx: &mut Tx) {
        self.devices.ui.viewer_mode = mode;
    }

    fn on_mini_player_layout_change(&mut self, geometry: MiniPlayerGeometry, _tx: &mut Tx) {
        self.devices.ui.workspace.set_geometry(geometry);
    }

    fn devices_viewport(&self) -> (f32, f32) {
        self.viewport()
    }

    fn devices_now_ms(&self) -> i64 {
        self.now()
    }

    fn devices_utc_offset_ms(&self) -> i64 {
        let zone = aiden_schedule::tz::system_timezone();
        let offset = aiden_schedule::tz::utc_offset_secs(&zone, self.now().div_euclid(1000)).unwrap_or(0);
        i64::from(offset) * 1000
    }

    /// Every device command runs on the device worker through the real IPC router; its result
    /// comes back through [`poll`].
    fn on_device_command(&mut self, command: DevicesCommand, tx: &mut Tx) {
        match command {
            DevicesCommand::Refresh => {
                self.devices.ui.load_error = None;
                self.devices.run(
                    |service| ipc_state(service, "devices:refresh", &[]),
                    |app, result, _tx| match result {
                        Ok(state) => {
                            app.devices.ui.load_error = None;
                            app.devices.apply_snapshot(state);
                        }
                        Err(error) => app.devices.ui.load_error = Some(error),
                    },
                );
            }
            DevicesCommand::SetEnabled { enabled } => self.set_device_consent(DeviceConsentKind::Streaming, enabled),
            DevicesCommand::SetAgentAccess { enabled } => {
                self.set_device_consent(DeviceConsentKind::AgentAccess, enabled);
            }
            DevicesCommand::SetShareWithPairedHosts { enabled } => {
                self.set_device_consent(DeviceConsentKind::PeerSharing, enabled);
            }
            DevicesCommand::SetMobileSharing { enabled } => {
                self.set_device_consent(DeviceConsentKind::MobileSharing, enabled);
            }
            DevicesCommand::SetAutoShowFloating { enabled } => {
                self.devices.ui.auto_show_floating = enabled;
                self.devices.ui.workspace.set_auto_float(enabled);
            }
            DevicesCommand::OpenDevice { host_id, device_id } => {
                let chat_id = self.device_chat_id();
                let opened_for = chat_id.clone();
                self.devices.ui.notice = None;
                self.devices.run(
                    move |service| {
                        let value = ipc_value(
                            service,
                            "devices:open",
                            &[serde_json::json!({
                                "chatId": chat_id,
                                "hostId": host_id,
                                "deviceId": device_id,
                            })],
                        )?;
                        serde_json::from_value::<DeviceSession>(value).map_err(|e| e.to_string())
                    },
                    move |app, opened, _tx| match opened {
                        Ok(session) => {
                            if app.device_chat_id() != opened_for {
                                return;
                            }
                            let key = (session.host_id, session.device_id);
                            let tab_key = device_tab_key(&key.0, &key.1);
                            let chat = app.device_chat_id();
                            app.devices.ui.workspace.update_tabs(&chat, |tabs| tabs.open(&tab_key));
                            let ui = &mut app.devices.ui;
                            ui.auto_show_floating = ui.workspace.auto_float();
                            ui.can_float = true;
                            app.devices.show_session(Some(key));
                        }
                        Err(error) => app.devices.ui.notice = Some(error),
                    },
                );
            }
            DevicesCommand::CloseSession { host_id, device_id }
            | DevicesCommand::ForceCloseSession { host_id, device_id } => {
                self.close_device_session(host_id, device_id, false);
            }
            DevicesCommand::ShutdownSession { host_id, device_id } => {
                self.close_device_session(host_id, device_id, true);
            }
            DevicesCommand::FloatSession { host_id, device_id } => {
                let key = (host_id, device_id);
                let tab_key = device_tab_key(&key.0, &key.1);
                let chat = self.device_chat_id();
                self.devices.ui.floating_session = Some(key.clone());
                self.devices.ui.workspace.set_floating(&chat, Some(tab_key.clone()));
                self.devices.ui.workspace.update_tabs(&chat, |tabs| tabs.select(&tab_key));
                self.devices.show_session(Some(key));
            }
            DevicesCommand::HideFloating { .. } => {
                self.devices.ui.floating_session = None;
                let chat = self.device_chat_id();
                self.devices.ui.workspace.set_floating(&chat, None);
            }
            DevicesCommand::DockSession { host_id, device_id } => {
                let key = (host_id, device_id);
                let tab_key = device_tab_key(&key.0, &key.1);
                let chat = self.device_chat_id();
                self.devices.ui.floating_session = None;
                self.devices.ui.workspace.set_floating(&chat, None);
                self.devices.ui.workspace.update_tabs(&chat, |tabs| tabs.open(&tab_key));
                self.devices.show_session(Some(key));
                let devices_tab = crate::environment_ui::EnvironmentTab::Devices;
                if !(self.environment_ui.tools_open && self.environment_ui.active_tab == devices_tab) {
                    self.open_environment_tab(devices_tab, tx);
                }
            }
            DevicesCommand::ViewerAction { host_id, device_id, action } => {
                let sent = action.clone();
                self.devices.run(
                    move |s| s.send_input_event(&host_id, &device_id, &action),
                    move |app, result, _tx| match result {
                        Ok(()) => app.devices.sent_inputs.push(sent),
                        Err(error) => app.devices.ui.notice = Some(error),
                    },
                );
            }
            DevicesCommand::AttachScreenshot { host_id, device_id } => {
                let chat_id = self.device_chat_id();
                let target_chat = chat_id.clone();
                let name =
                    format!("{} screenshot.png", self.devices.device_name(&host_id, &device_id).replace('/', "-"));
                self.devices.run(
                    move |s| {
                        let png = match dispatch_device_channel(
                            s,
                            "devices:screenshot",
                            &[serde_json::json!({ "hostId": host_id, "deviceId": device_id })],
                        )? {
                            DeviceIpcReply::Bytes(bytes) => bytes,
                            _ => return Err("The simulator screenshot failed.".to_owned()),
                        };
                        // Attachments are read from a file; this one exists only for that.
                        let folder = s.screenshot_dir(&chat_id)?.join(new_ssh_device_host_id());
                        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                        let file = folder.join(name);
                        let attachment = std::fs::write(&file, &png)
                            .map_err(|e| e.to_string())
                            .and_then(|()| crate::hosts::composer::read_attachment(&file));
                        let _ignored = std::fs::remove_dir_all(&folder);
                        attachment
                    },
                    move |app, attachment, _tx| match attachment {
                        Ok(attachment) => {
                            if !crate::turns::queue::deliver_images(app, &target_chat, &[attachment]) {
                                app.toast_now(aiden_ui::toast::ToastKind::Normal, COMPOSER_IMAGE_UNAVAILABLE, None);
                            }
                        }
                        Err(error) => app.devices.ui.notice = Some(error),
                    },
                );
            }
            DevicesCommand::SaveScreenshot { host_id, device_id, .. } => {
                let name = self.device_capture_name(&host_id, &device_id, self.now(), "png");
                let arg = serde_json::json!({ "hostId": host_id, "deviceId": device_id });
                save_capture(name, "png", tx, move |app, path| {
                    let chosen = path.as_ref().map(|p| p.to_string_lossy().into_owned());
                    // The channel would take the picture before it learned the save was cancelled.
                    if chosen.is_none() {
                        return;
                    }
                    app.devices.feature_ipc("devices:screenshot-save", arg, chosen, |app, saved, _tx| {
                        app.device_capture_settled(saved);
                    });
                });
            }
            DevicesCommand::ToggleRecording { host_id, device_id } => {
                let noun = self.devices.device_noun(&host_id, &device_id);
                let active = self.devices.recordings.iter().find(|info| {
                    info.host_id == host_id
                        && info.device_id == device_id
                        && matches!(info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping)
                });
                if let Some(info) = active {
                    let arg = serde_json::json!({ "id": info.id });
                    self.devices.feature_ipc("devices:recording-stop", arg, None, |app, stopped, _tx| {
                        if let Err(error) = stopped {
                            app.toast_error_now(&error, None);
                        }
                    });
                    return;
                }
                let Some(platform) = self.device_platform(&host_id, &device_id) else {
                    self.devices.ui.notice = Some(format!("That {noun} is no longer available."));
                    return;
                };
                let target = DeviceFeatureTarget { platform, host_id: host_id.clone(), device_id: device_id.clone() };
                let Ok(target_json) = serde_json::to_value(&target) else { return };
                let chat_id = self.device_chat_id();
                let arg = serde_json::json!({
                    "chatId": chat_id,
                    "platform": target_json.get("platform"),
                    "hostId": host_id,
                    "deviceId": device_id,
                });
                self.devices.feature_ipc("devices:recording-start", arg, None, |app, started, _tx| {
                    if let Err(error) = started {
                        app.toast_error_now(&error, None);
                    }
                });
            }
            DevicesCommand::ConnectSshHost { host_id } | DevicesCommand::StartHost { host_id } => {
                let arg = serde_json::json!(host_id);
                self.devices.run(
                    move |service| ipc_state(service, "devices:start-host", &[arg]),
                    |app, result, _tx| match result {
                        Ok(state) => app.devices.apply_snapshot(state),
                        Err(error) => {
                            app.devices.ui.maintenance.last_error = Some(error.clone());
                            app.devices.ui.notice = Some(error);
                        }
                    },
                );
            }
            DevicesCommand::DisconnectSshHost { host_id } => {
                self.devices.run(
                    move |s| s.close_host_ssh(&host_id),
                    |app, result, _tx| {
                        if let Err(error) = result {
                            app.devices.ui.notice = Some(error);
                        }
                    },
                );
            }
            DevicesCommand::RemoveHelpers { host_id } => match host_id {
                None => {
                    // Removing turns streaming off, for the job that is running too.
                    if self.devices.enabled_by_flag {
                        self.devices.view.begin_revoke(DeviceConsentKind::Streaming);
                        self.devices.ui.maintenance.in_progress = true;
                    }
                    self.devices.run(
                        |service| ipc_state(service, "devices:remove-tools", &[]),
                        |app, result, _tx| {
                            app.devices.ui.maintenance.in_progress = false;
                            match result {
                                Ok(state) => app.devices.apply_snapshot(state),
                                Err(error) => {
                                    app.devices.ui.maintenance.last_error = Some(error.clone());
                                    app.devices.ui.notice = Some(error);
                                }
                            }
                        },
                    );
                }
                Some(_) => self.devices.ui.notice = Some("Remove helpers on that Mac itself.".to_owned()),
            },
            DevicesCommand::PruneHelpers { host_id } => match host_id {
                None => {
                    self.devices.ui.maintenance.in_progress = true;
                    self.devices.run(
                        |service| ipc_value(service, "devices:prune-tools", &[]).map(|_| ()),
                        |app, result, _tx| {
                            app.devices.ui.maintenance.in_progress = false;
                            if let Err(error) = result {
                                app.devices.ui.maintenance.last_error = Some(error.clone());
                                app.devices.ui.notice = Some(error);
                            }
                        },
                    );
                }
                Some(_) => self.devices.ui.notice = Some("Remove helpers on that Mac itself.".to_owned()),
            },
            DevicesCommand::UpdateTool { host_id, tool } => {
                let host_id = host_id.unwrap_or_else(|| LOCAL_DEVICE_HOST_ID.to_string());
                let tool = if tool == "agent" { "agent" } else { "hub" };
                let args = vec![serde_json::json!({ "hostId": host_id, "tool": tool })];
                if let Some(row) = self.devices.ssh_hosts.iter_mut().find(|row| row.config.id == host_id) {
                    row.maintenance =
                        HostMaintenanceUi { in_progress: true, active_action: Some(tool.to_owned()), last_error: None };
                }
                self.devices.run(
                    move |service| ipc_state(service, "devices:update-tool", &args),
                    |app, result, _tx| match result {
                        Ok(state) => app.devices.apply_snapshot(state),
                        Err(error) => {
                            app.devices.ui.maintenance.last_error = Some(error.clone());
                            app.devices.ui.notice = Some(error);
                        }
                    },
                );
            }
            DevicesCommand::InspectTools => {
                self.devices.run(
                    |service| ipc_state(service, "devices:inspect-tools", &[]),
                    |app, result, _tx| match result {
                        Ok(state) => app.devices.apply_snapshot(state),
                        Err(error) => app.devices.ui.notice = Some(error),
                    },
                );
            }
            DevicesCommand::SaveSshHost { draft } => {
                let mut draft = draft;
                if self.devices.ui.ssh_editor.editing_id.is_none() {
                    draft.id = new_ssh_device_host_id();
                }
                let config = match validate_ssh_device_host_draft(&draft) {
                    Ok(config) => config,
                    Err(errors) => {
                        self.devices.ui.ssh_editor.error = Some(first_ssh_draft_error(errors));
                        return;
                    }
                };
                let Ok(args) = serde_json::to_value(&config).map(|value| vec![value]) else {
                    self.devices.ui.ssh_editor.error = Some("The host could not be saved.".to_owned());
                    return;
                };
                self.devices.run(
                    move |service| ipc_state(service, "devices:ssh-save", &args),
                    |app, saved, _tx| match saved {
                        Ok(state) => {
                            app.devices.ui.ssh_editor = Default::default();
                            app.devices.ui.notice = None;
                            app.devices.apply_snapshot(state);
                        }
                        Err(error) => app.devices.ui.ssh_editor.error = Some(error),
                    },
                );
            }
            DevicesCommand::RemoveSshHost { host_id } => {
                self.devices.run(
                    move |service| ipc_state(service, "devices:ssh-remove", &[serde_json::json!(host_id)]),
                    |app, removed, _tx| match removed {
                        Ok(state) => {
                            app.devices.ui.ssh_editor.remove_confirm = None;
                            app.devices.ui.ssh_editor.menu_for = None;
                            app.devices.apply_snapshot(state);
                        }
                        Err(error) => app.devices.ui.ssh_editor.error = Some(error),
                    },
                );
            }
            DevicesCommand::TestSshHost { draft } => {
                let config = match validate_ssh_device_host_draft(&draft) {
                    Ok(config) => config,
                    Err(errors) => {
                        self.devices.ui.ssh_editor.error = Some(first_ssh_draft_error(errors));
                        return;
                    }
                };
                let check_key = if self.devices.ui.ssh_editor.open {
                    self.devices.ui.ssh_editor.editing_id.clone().unwrap_or_default()
                } else {
                    config.id.clone()
                };
                self.devices.ui.ssh_editor.checks.insert(check_key.clone(), DeviceHostCheck::Pending);
                self.devices.ui.ssh_editor.error = None;
                let Ok(args) = serde_json::to_value(&config).map(|value| vec![value]) else { return };
                self.devices.run(
                    move |service| {
                        let value = ipc_value(service, "devices:ssh-test", &args)?;
                        aiden_devices::shared::device_ssh_hosts::parse_device_host_check(&value)
                            .ok_or_else(|| "The host answered with an invalid check.".to_owned())
                    },
                    move |app, check, _tx| match check {
                        Ok(check) => {
                            app.devices.ui.ssh_editor.checks.insert(check_key, check);
                        }
                        Err(error) => {
                            app.devices.ui.ssh_editor.checks.insert(check_key, DeviceHostCheck::Failed { error });
                        }
                    },
                );
            }
            DevicesCommand::SetAxOverlay { host_id, device_id, enabled } => {
                let _ = (host_id, device_id);
                self.devices.ui.ax_overlay_enabled = enabled;
                self.devices.ui.ax_hover = None;
                self.devices.ui.ax_hover_frame = None;
                self.devices.ax_elements.clear();
                self.devices.ax_in_flight = false;
                self.devices.ui.notice = None;
                if enabled {
                    self.devices.ax_next_poll_ms = Some(0);
                    self.devices.ui.ax_root = None;
                    self.devices.ui.ax_status = Some(AxOverlayStatus { loading: true, count: 0, error: None });
                    let now = self.now();
                    self.devices.poll_ax(now);
                } else {
                    self.devices.ui.ax_status = None;
                    self.devices.ui.ax_root = None;
                    self.devices.ax_next_poll_ms = None;
                }
            }
            DevicesCommand::ToggleLog { .. } => {
                self.devices.ui.log_open = !self.devices.ui.log_open;
                if self.devices.ui.log_open {
                    self.devices.ui.log_filter = rune::TextEdit::new("");
                    self.devices.ui.log.error = None;
                } else {
                    if let Some((_, _, _, stop)) = self.devices.event_feed.take() {
                        stop.store(true, Ordering::SeqCst);
                    }
                    self.devices.ui.log.feed = None;
                }
            }
            DevicesCommand::ClearLog => {
                self.devices.ui.log.buffer.clear();
                if let Some(frozen) = &mut self.devices.ui.log.frozen {
                    frozen.clear();
                }
                self.devices.ui.log.error = None;
                self.devices.event_log.clear();
            }
            DevicesCommand::PasteText { host_id, device_id, text } => {
                if text.is_empty() {
                    self.toast_error_now("The clipboard has no text.", None);
                    return;
                }
                let Some(platform) = self.device_platform(&host_id, &device_id) else {
                    self.toast_error_now("That simulator is no longer available.", None);
                    return;
                };
                let target = DeviceFeatureTarget { platform, host_id: host_id.clone(), device_id: device_id.clone() };
                let Ok(arg) = serde_json::to_value(&target) else { return };
                let pasted = text.clone();
                self.devices.feature_job(move |host| {
                    host.clipboard.set_read(&text);
                    let result = host.ipc("devices:clipboard-paste", Some(&arg), None);
                    Some(Box::new(move |app, _tx| match result {
                        Ok(value) => {
                            let bytes = value.get("bytes").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
                            app.devices.pasted_texts.push(pasted);
                            app.devices.ui.notice = None;
                            if platform == DevicePlatform::Ios {
                                app.devices.press_paste(&(host_id, device_id), bytes);
                            }
                        }
                        Err(error) => app.toast_error_now(&error, None),
                    }))
                });
            }
            DevicesCommand::CopyText { host_id, device_id } => {
                let noun = self.devices.device_noun(&host_id, &device_id);
                let Some(platform) = self.device_platform(&host_id, &device_id) else {
                    self.toast_error_now("That simulator is no longer available.", None);
                    return;
                };
                let target = DeviceFeatureTarget { platform, host_id, device_id };
                let Ok(arg) = serde_json::to_value(&target) else { return };
                self.devices.feature_job(move |host| {
                    let result = host.ipc("devices:clipboard-copy", Some(&arg), None);
                    let text = host.clipboard.take_written().unwrap_or_default();
                    Some(Box::new(move |app, tx| match result {
                        Ok(value) => {
                            let bytes = value.get("bytes").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
                            tx.copy(text);
                            let copied = format!("Copied {} from the {noun}.", size_label(bytes));
                            app.toast_now(aiden_ui::toast::ToastKind::Success, &copied, None);
                        }
                        Err(error) => app.toast_error_now(&error, None),
                    }))
                });
            }
            DevicesCommand::SetAndroidFold { host_id, device_id, posture } => {
                let parsed = FoldPosture::parse(&posture.replace('-', "_")).unwrap_or(FoldPosture::Opened);
                let now = (self.devices.proxy_now_ms)();
                let Some(request_id) = self.devices.fold_controller.change(parsed, now) else {
                    self.devices.ui.notice =
                        Some("This emulator's fold posture cannot be changed right now.".to_owned());
                    return;
                };
                self.devices.ui.android_fold = self.devices.fold_controller.snapshot().clone();
                let key = (host_id.clone(), device_id.clone());
                self.devices.run(
                    move |s| s.set_android_fold(&host_id, &device_id, &posture),
                    move |app, result, _tx| {
                        let (ok_state, error) = match result {
                            Ok(fold) => {
                                app.devices.android_fold = Some(fold.clone());
                                (
                                    Ok(AndroidFoldState {
                                        supported: true,
                                        posture: Some(fold.posture),
                                        hinge_angle: Some(fold.angle_deg),
                                    }),
                                    None,
                                )
                            }
                            Err(error) => (Err(error.clone()), Some(error)),
                        };
                        let next_read = app.devices.fold_controller.finish_write(request_id, ok_state);
                        app.devices.ui.android_fold = app.devices.fold_controller.snapshot().clone();
                        if let Some(error) = error {
                            app.devices.ui.notice = Some(error);
                        }
                        if let Some(read_id) = next_read {
                            app.devices.queue_fold_read(&key, read_id);
                        }
                    },
                );
            }
            DevicesCommand::EraseDevice { host_id, device_id } => self.erase_device(host_id, device_id),
            DevicesCommand::ViewerPointer { host_id, device_id, phase, x, y, second } => {
                let key = (host_id, device_id);
                let label = format!("touch:{phase}:{:.3},{:.3}", x, y);
                self.devices.sent_inputs.push(label);
                if let Some(stream) = self.devices.streams.get(&key) {
                    let _ignored = stream.input.send(StreamInput::Pointer { phase, x, y, second });
                }
            }
            DevicesCommand::ViewerKey { host_id, device_id, code, phase } => {
                let key = (host_id, device_id);
                self.devices.sent_inputs.push(format!("key:{code}:{phase}"));
                if let Some(stream) = self.devices.streams.get(&key).filter(|_| phase == "down") {
                    let _ignored = stream.input.send(StreamInput::Key { code });
                }
            }
            // Only the Bot computer viewer's hub reads scroll packets; serve-sim has none.
            DevicesCommand::ViewerScroll { .. } => {}
        }
    }
}

fn first_ssh_draft_error(errors: aiden_devices::shared::device_ssh_hosts::SshDeviceHostDraftErrors) -> String {
    errors
        .target
        .or(errors.label)
        .or(errors.port)
        .or(errors.identity_file)
        .unwrap_or_else(|| "Invalid SSH host".to_owned())
}

/// `sizeLabel` (`device-clipboard-controls.tsx`).
fn size_label(bytes: usize) -> String {
    if bytes < 1024 { format!("{bytes} bytes") } else { format!("{:.1} KB", bytes as f64 / 1024.0) }
}

/// Asks where a screenshot or a recording goes; `None` when the person cancelled.
fn save_capture(name: String, extension: &str, tx: &mut Tx, chosen: impl FnOnce(&mut App, Option<PathBuf>) + 'static) {
    let filter = if extension == "png" { "PNG image" } else { "MPEG-4 video" };
    let options = rune::FileDialogOptions {
        title: String::new(),
        directory: None,
        file_name: Some(name),
        filters: vec![(filter.to_owned(), vec![extension.to_owned()])],
    };
    tx.save_file(options, move |app: &mut App, result, _tx: &mut Tx| match result {
        Ok(path) => chosen(app, path),
        Err(error) => {
            app.toast_error_now(&error.to_string(), None);
            chosen(app, None);
        }
    });
}

impl App {
    /// The chat whose sessions the Devices tab shows.
    fn device_chat_id(&self) -> String {
        self.devices.ui.active_chat_id.clone().unwrap_or_else(|| self.composer_chat_id())
    }

    fn device_platform(&self, host_id: &str, device_id: &str) -> Option<DevicePlatform> {
        self.devices
            .service_state
            .as_ref()?
            .devices
            .iter()
            .find(|device| device.host_id == host_id && device.id == device_id)
            .map(|device| device.platform)
    }

    /// `DeviceService.reveal`: an agent opened or closed a device for `chat_id`.
    fn on_device_reveal(&mut self, chat_id: &str, target: Option<(String, String)>, tx: &mut Tx) {
        if !self.devices.devices_enabled() {
            return;
        }
        let active = self.device_chat_id();
        let auto_float = self.devices.ui.workspace.auto_float();
        let action = device_reveal_action(chat_id, Some(&active), target.is_some(), auto_float, true);
        if action == DeviceRevealAction::Ignore {
            return;
        }
        match target {
            Some((host_id, device_id)) => {
                let key = (host_id.clone(), device_id.clone());
                let tab_key = device_tab_key(&host_id, &device_id);
                self.devices.ui.workspace.update_tabs(chat_id, |tabs| tabs.open(&tab_key));
                if action == DeviceRevealAction::Float {
                    self.devices.ui.ax_overlay_enabled = false;
                    self.devices.ui.workspace.set_floating(&active, Some(tab_key));
                    self.devices.ui.floating_session = Some(key.clone());
                    self.devices.show_session(Some(key));
                } else {
                    self.devices.ui.workspace.set_floating(&active, None);
                    self.devices.ui.floating_session = None;
                    self.devices.show_session(Some(key));
                    self.open_environment_tab(crate::environment_ui::EnvironmentTab::Devices, tx);
                }
            }
            None => {
                if active == chat_id {
                    self.devices.ui.floating_session = None;
                    self.devices.ui.workspace.set_floating(&active, None);
                    self.devices.show_session(None);
                }
            }
        }
    }

    /// `erase` (`device-erase-control.tsx`). A simulator's confirmation stays up, busy, until it is
    /// erased. An emulator's id changes when it shuts down, so its dialog goes at once and a toast
    /// shows the progress of the wipe boot.
    fn erase_device(&mut self, host_id: String, device_id: String) {
        let key = (host_id.clone(), device_id.clone());
        let Some(platform) = self.device_platform(&host_id, &device_id) else {
            self.devices.ui.erase_confirm = None;
            self.toast_error_now("That device is no longer available.", None);
            return;
        };
        if !self.devices.erasing.insert(key.clone()) {
            return;
        }
        let progress = (platform == DevicePlatform::Android).then(|| {
            self.devices.ui.erase_confirm = None;
            let name = self.devices.device_name(&host_id, &device_id);
            let spec = aiden_ui::toast::ToastSpec {
                kind: aiden_ui::toast::ToastKind::Loading,
                title: format!("Erasing {name}… It boots once, out of view, to reset."),
                duration_ms: Some(f64::INFINITY),
                ..Default::default()
            };
            let now = self.now() as f64;
            self.toasts.push(spec, crate::app::toast_height(false), now)
        });
        let target = DeviceFeatureTarget { platform, host_id, device_id };
        let arg = serde_json::to_value(&target).unwrap_or_default();
        self.devices.feature_ipc("devices:erase", arg, None, move |app, erased, _tx| {
            app.devices.erasing.remove(&key);
            if let Some(progress) = progress {
                let now = app.now() as f64;
                app.toasts.dismiss(progress, now);
            } else if app.devices.ui.erase_confirm.as_ref() == Some(&key) {
                app.devices.ui.erase_confirm = None;
            }
            match erased {
                Ok(value) => {
                    let id = value.get("deviceId").and_then(serde_json::Value::as_str).unwrap_or(&key.1).to_owned();
                    app.devices.erased_devices.push(id.clone());
                    app.devices.ui.erase_offer = Some((key.0, id));
                }
                Err(error) => app.toast_error_now(&error, None),
            }
        });
    }

    /// A saved capture is named in a toast; a cancelled one says nothing.
    fn device_capture_settled(&mut self, saved: Result<serde_json::Value, String>) {
        match saved {
            Ok(value) => {
                if let Some(DeviceSaveResult::Saved { path }) =
                    aiden_devices::shared::device_features::parse_device_save_result(&value)
                {
                    self.device_capture_saved(Path::new(&path));
                }
            }
            Err(error) => self.toast_error_now(&error, None),
        }
    }

    fn set_device_consent(&mut self, kind: DeviceConsentKind, granted: bool) {
        // Turning access off holds for agents and paired devices now, not after the running job.
        if !granted && self.devices.enabled_by_flag {
            self.devices.view.begin_revoke(kind);
        }
        let kind_name = match kind {
            DeviceConsentKind::Streaming => "streaming",
            DeviceConsentKind::AgentAccess => "agentAccess",
            DeviceConsentKind::PeerSharing => "peerSharing",
            DeviceConsentKind::MobileSharing => "mobileSharing",
        };
        let args = vec![serde_json::json!(kind_name), serde_json::json!(granted)];
        self.devices.run(
            move |service| ipc_state(service, "devices:consent", &args),
            |app, result, _tx| match result {
                Ok(state) => app.devices.apply_snapshot(state),
                Err(error) => app.devices.ui.notice = Some(error),
            },
        );
    }

    fn device_capture_name(&self, host_id: &str, device_id: &str, at_ms: i64, extension: &str) -> String {
        let at = local_timestamp_at(at_ms);
        device_capture_file_name(&self.devices.device_name(host_id, device_id), at, extension)
    }

    /// `toast.success(`Saved ${fileName}.`)`.
    fn device_capture_saved(&mut self, path: &Path) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.toast_now(aiden_ui::toast::ToastKind::Success, &format!("Saved {name}."), Some(&path.to_string_lossy()));
    }

    fn close_device_session(&mut self, host_id: String, device_id: String, shutdown: bool) {
        // The floating player can show a device that another chat opened.
        let active = self.device_chat_id();
        let chat_id = self
            .devices
            .service_state
            .as_ref()
            .map(|state| state.sessions.iter().filter(|s| s.host_id == host_id && s.device_id == device_id))
            .and_then(|mut sessions| {
                sessions.clone().find(|s| s.chat_id == active).or_else(|| sessions.next()).map(|s| s.chat_id.clone())
            })
            .unwrap_or(active);
        // The session goes at once, even while a long device job holds the service.
        self.devices.view.close_session(&chat_id, &host_id, &device_id);
        if let Some(state) = &mut self.devices.service_state {
            state.sessions.retain(|s| !(s.chat_id == chat_id && s.host_id == host_id && s.device_id == device_id));
        }
        let closed = (host_id.clone(), device_id.clone());
        let closed_chat = chat_id.clone();
        self.devices.run(
            move |service| {
                ipc_unit(
                    service,
                    "devices:close",
                    &[serde_json::json!({
                        "chatId": chat_id,
                        "hostId": host_id,
                        "deviceId": device_id,
                        "shutdown": shutdown,
                    })],
                )
            },
            move |app, result, _tx| {
                let ui = &mut app.devices.ui;
                if let Err(error) = result {
                    ui.notice = Some(error);
                    // A device that refused to shut down is still open when its session is.
                    if shutdown {
                        return;
                    }
                }
                if ui.floating_session.as_ref() == Some(&closed) {
                    ui.floating_session = None;
                    ui.workspace.set_floating(&closed_chat, None);
                }
                if ui.selected_session.as_ref() == Some(&closed) {
                    app.devices.show_session(None);
                }
            },
        );
    }
}

/// One of this file's destructive confirmations (`AlertDialog`).
struct Confirmation<'a> {
    key: &'a str,
    title: &'a str,
    description: &'a str,
    confirm_label: &'a str,
    busy: bool,
    /// What opened it, for focus return.
    opener: &'a str,
}

fn confirmation(
    s: &App,
    copy: &Confirmation<'_>,
    cancel: fn(&mut App),
    confirm: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    let (p, t, m) = kit(s);
    let mut state = DialogState::new();
    state.open = true;
    state.busy = copy.busy;
    state.opener = Some(copy.opener.to_owned());
    let footer = dialog_footer(
        DialogActions::<App> {
            key: copy.key,
            cancel_label: None,
            confirm_label: Some(copy.confirm_label),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(move |s, _tx| cancel(s)),
            on_confirm: Box::new(confirm),
        },
        &state,
        &p,
        &t,
    );
    alert_dialog::<App>(
        AlertFrame {
            key: copy.key,
            title: copy.title,
            description: Some(copy.description),
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        None,
        footer,
        move |s, _tx| cancel(s),
        &m,
        &p,
        &t,
    )
}

/// The viewer's Shut down and Erase dialogs, for the window's top layer: inside the panel they
/// would be placed against, and clipped by, the panel.
pub fn viewer_dialogs(s: &App) -> Vec<El> {
    let ui = &s.devices.ui;
    let mut out = Vec::new();
    if let Some((host_id, device_id)) = ui.shutdown_confirm.clone() {
        let name = s.devices.device_name(&host_id, &device_id);
        let noun = s.devices.device_noun(&host_id, &device_id);
        let copy = Confirmation {
            key: "device-shutdown",
            title: &format!("Shut down {name}?"),
            description: &format!(
                "The {noun} and any apps running on it stop. Close {noun} instead keeps it running in the background."
            ),
            confirm_label: "Shut down",
            busy: false,
            opener: "viewer-shutdown",
        };
        out.push(confirmation(
            s,
            &copy,
            |s| s.devices.ui.shutdown_confirm = None,
            move |s, tx| {
                s.devices.ui.shutdown_confirm = None;
                let (host_id, device_id) = (host_id.clone(), device_id.clone());
                s.on_device_command(DevicesCommand::ShutdownSession { host_id, device_id }, tx);
            },
        ));
    }
    if let Some(key) = ui.erase_confirm.clone() {
        let (host_id, device_id) = key.clone();
        let name = s.devices.device_name(&host_id, &device_id);
        let noun = s.devices.device_noun(&host_id, &device_id);
        let busy = s.devices.erasing.contains(&key);
        let copy = Confirmation {
            key: "device-erase",
            title: &format!("Erase {name}?"),
            description: &format!(
                "All content and settings on {name} are erased, including installed apps and their data. The {noun} shuts down first if it is running. This cannot be undone."
            ),
            confirm_label: if busy { "Erasing…" } else { "Erase" },
            busy,
            opener: "feat-erase",
        };
        // Erasing wipes the device for good: the person's to do, never Aiden Live's.
        out.push(
            confirmation(
                s,
                &copy,
                |s| s.devices.ui.erase_confirm = None,
                move |s, tx| {
                    let (host_id, device_id) = (host_id.clone(), device_id.clone());
                    s.on_device_command(DevicesCommand::EraseDevice { host_id, device_id }, tx);
                },
            )
            .data(DeviceLiveGuard("you")),
        );
    }
    if let Some((host_id, device_id)) = ui.erase_offer.clone() {
        out.push(erase_offer_dialog(s, host_id, device_id));
    }
    out
}

/// "… was erased": boot the device again or close its session.
fn erase_offer_dialog(s: &App, host_id: String, device_id: String) -> El {
    let (p, t, m) = kit(s);
    let name = s.devices.device_name(&host_id, &device_id);
    let noun = s.devices.device_noun(&host_id, &device_id);
    let mut state = DialogState::new();
    state.open = true;
    let (boot_host, boot_device) = (host_id.clone(), device_id.clone());
    let close = move |s: &mut App| {
        s.devices.ui.erase_offer = None;
        s.close_device_session(host_id.clone(), device_id.clone(), false);
    };
    let dismiss = close.clone();
    let footer = dialog_footer(
        DialogActions::<App> {
            key: "device-erase-offer",
            cancel_label: Some(&format!("Close {noun}")),
            confirm_label: Some("Boot"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s, _tx| close(s)),
            on_confirm: Box::new(move |s, tx| {
                s.devices.ui.erase_offer = None;
                let (host_id, device_id) = (boot_host.clone(), boot_device.clone());
                s.on_device_command(DevicesCommand::OpenDevice { host_id, device_id }, tx);
            }),
        },
        &state,
        &p,
        &t,
    );
    dialog::<App>(
        DialogFrame {
            key: "device-erase-offer",
            title: &format!("{name} was erased"),
            description: Some(&format!(
                "It is shut down. Boot it again to keep using it here, or close it; you can open it later from the {noun} list."
            )),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        el(),
        Some(footer),
        move |s, _tx| dismiss(s),
        &m,
        &p,
        &t,
    )
}

/// Settings → Simulator's SSH host editor and Remove confirmation, for the window's top layer.
pub fn ssh_host_dialogs(s: &App) -> Vec<El> {
    let editor = &s.devices.ui.ssh_editor;
    let mut out = Vec::new();
    if editor.open {
        out.push(ssh_host_editor_dialog(s));
    }
    if let Some(host_id) = editor.remove_confirm.clone() {
        let label = s
            .devices
            .ssh_hosts
            .iter()
            .find(|h| h.config.id == host_id)
            .map_or_else(|| host_id.clone(), |h| h.config.label.clone());
        let copy = Confirmation {
            key: "ssh-remove",
            title: &format!("Remove {label}?"),
            description: "Aiden disconnects, stops the helpers it started on the host, and forgets it. Helpers installed on the host stay there.",
            confirm_label: "Remove host",
            busy: false,
            opener: &format!("ssh-more-{host_id}"),
        };
        out.push(confirmation(
            s,
            &copy,
            |s| s.devices.ui.ssh_editor.remove_confirm = None,
            move |s, tx| s.on_device_command(DevicesCommand::RemoveSshHost { host_id: host_id.clone() }, tx),
        ));
    }
    out
}

fn ssh_host_editor_dialog(s: &App) -> El {
    let (p, t, m) = kit(s);
    let title = if s.devices.ui.ssh_editor.editing_id.is_none() { "Add SSH host" } else { "Edit SSH host" };
    let mut state = DialogState::new();
    state.open = true;
    let footer = dialog_footer(
        DialogActions::<App> {
            key: "ssh-editor",
            cancel_label: None,
            confirm_label: Some("Save host"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s, _tx| s.devices.ui.ssh_editor = Default::default()),
            on_confirm: Box::new(|s, tx| {
                s.devices.ui.ssh_editor.save_attempted = true;
                let draft = s.devices.ui.ssh_editor.draft();
                if validate_ssh_device_host_draft(&draft).is_ok() {
                    s.on_device_command(DevicesCommand::SaveSshHost { draft }, tx);
                }
            }),
        },
        &state,
        &p,
        &t,
    );
    dialog::<App>(
        DialogFrame {
            key: "ssh-host-dialog",
            title,
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        col().key("ssh-host-dialog-body").w_full().gap(12.0).child(ssh_host_editor_form::<App>(s)),
        Some(footer),
        |s: &mut App, _tx| s.devices.ui.ssh_editor = Default::default(),
        &m,
        &p,
        &t,
    )
}

/// Renders the Environment → Devices tab body.
pub fn devices_tab_view(s: &App) -> El {
    let mut root = col()
        .key("environment-devices-panel")
        .role("tabpanel")
        .label("Devices")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(devices_panel(s));

    if let Some(notice) = &s.devices.ui.notice {
        let (p, t, _) = kit(s);
        root = root.child(rune::row().px(12.0).child(rune::text(notice.clone()).font(t.small).color(p.text2)));
    }

    if s.devices.ui.stream_status == ViewerStreamStatus::Offline
        && s.devices.ui.selected_session.is_some()
        && s.devices.ui.floating_session != s.devices.ui.selected_session
    {
        let (p, t, motion) = kit(s);
        root = root.child(
            rune::row().px(12.0).py(4.0).child(
                aiden_ui::components::button::Button::<App>::new("device-stream-reconnect", "Reconnect")
                    .variant(aiden_ui::components::button::Variant::Muted)
                    .size(aiden_ui::components::button::Size::Small)
                    .reduced(motion.reduced)
                    .on_press(|s: &mut App, _tx| s.devices.reconnect_stream())
                    .build(&p, &t),
            ),
        );
    }

    root
}

/// The floating device mini-player over the chat area: top right, under the chat's top bar and
/// beside a docked Environment panel (`deviceMiniPlayerFrame` for a fresh player).
pub fn mini_player_overlay(s: &App) -> Option<El> {
    use aiden_browser::ui_state::{BrowserFloatingSize, browser_floating_frame};

    use crate::environment_ui::{PANEL_EDGE_GUTTER, resolve_panel_layout};
    if !matches!(s.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. }) {
        return None;
    }
    let (width, height) = device_mini_player_source(floating_device_kind(s)?);
    let (window_w, window_h) = s.viewport();
    // A docked panel sits beside the chat; a floating one covers its right side.
    let panel_w = if s.environment_ui.tools_open {
        let layout = resolve_panel_layout(s.environment_ui.width, s.environment_container_width());
        if layout.inline { layout.width } else { layout.width + PANEL_EDGE_GUTTER }
    } else {
        0.0
    };
    let chat_w = (s.environment_container_width() - panel_w).max(0.0);
    let chat_x = window_w - s.environment_container_width();
    let frame = browser_floating_frame(
        BrowserFloatingSize { width, height },
        BrowserFloatingSize {
            width: f64::from(chat_w),
            height: f64::from((window_h - aiden_shell::look::HEADER_BAND).max(0.0)),
        },
        f64::from(DEVICE_MINI_PLAYER_CHROME_HEIGHT),
        None,
        None,
    );
    device_mini_player(
        s,
        DeviceMiniPlayerRect {
            x: chat_x + frame.x as f32,
            y: aiden_shell::look::HEADER_BAND + frame.y as f32,
            width: frame.width as f32,
            height: frame.height as f32,
        },
    )
}

/// Settings page registry entry: Settings → Simulator.
pub fn simulator_settings_page(
    s: &App,
    _section: aiden_settings_core::SettingsSection,
    _look: &aiden_feature_settings::Look,
) -> El {
    simulator_settings_view(s)
}

/// Renders Settings → Simulator + SSH hosts section.
pub fn simulator_settings_view(s: &App) -> El {
    let (p, t, _) = kit(s);
    let streaming_enabled = s.devices.service_state.as_ref().is_some_and(|st| st.consent.streaming);
    let mut root = col()
        .key("settings-simulators-page")
        .w_full()
        .h_full()
        .gap(16.0)
        .child(simulator_settings(s, s.devices.devices_enabled()));
    let ui = &s.devices.ui.ssh_editor;
    let editor_draft = ui.open.then(|| ui.draft());
    let install_confirm = ui.install_confirm.clone();
    root = root.child(simulator_ssh_hosts_section_with_host(
        s,
        &p,
        &t,
        streaming_enabled,
        &s.devices.ssh_hosts,
        editor_draft.as_ref(),
        install_confirm.as_deref(),
    ));

    root
}

struct DesktopPeerRegistryPort {
    registry: Arc<aiden_peer::PeerHostRegistry>,
}

/// Paired-Mac requests run here. The device service is synchronous and is called both from its own
/// worker and from inside the Remote server's runtime, where blocking on that runtime would panic.
static PEER_RUNTIME: LazyLock<Option<tokio::runtime::Runtime>> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("device-peers").enable_all().build().ok()
});

fn block_on_peer<F>(future: F) -> Option<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    PEER_RUNTIME.as_ref()?.spawn(async move {
        let _ignored = reply.send(future.await);
    });
    answer.recv().ok()
}

impl PeerRegistryPort for DesktopPeerRegistryPort {
    fn list_hosts(&self) -> Vec<DevicePeerHost> {
        let reg = Arc::clone(&self.registry);
        block_on_peer(async move { reg.list().await })
            .and_then(Result::ok)
            .unwrap_or_default()
            .into_iter()
            .map(|h| DevicePeerHost { id: h.id, name: h.name, enabled: h.enabled })
            .collect()
    }

    fn request(
        &mut self,
        host_id: &str,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, PeerDeviceError> {
        let reg = Arc::clone(&self.registry);
        let aiden_body = body.and_then(|v| serde_json::to_string(&v).ok()).and_then(|s| aiden_json::parse(&s).ok());
        let req = aiden_peer::PeerRequest {
            method: Some(method.to_string()),
            path: path.to_string(),
            body: aiden_body,
            ..Default::default()
        };
        let opts = aiden_peer::PeerRegistryRequestOptions::default();
        let host_id = host_id.to_string();
        let response = block_on_peer(async move { reg.request(&host_id, req, None, opts).await })
            .ok_or_else(|| PeerDeviceError::Transport("The paired Mac could not be reached.".to_owned()))?;
        match response {
            Ok(aiden_peer::PeerRegistryResponse::Json(val)) => {
                let s = aiden_json::to_string(&val);
                serde_json::from_str(&s).map_err(|_| PeerDeviceError::InvalidResponse)
            }
            Ok(_) => Err(PeerDeviceError::InvalidResponse),
            Err(aiden_peer::PeerRegistryError::Transport(err)) => {
                if let Some(status) = err.status {
                    Err(PeerDeviceError::RequestFailed { status, message: err.to_string() })
                } else {
                    Err(PeerDeviceError::Transport(err.to_string()))
                }
            }
            Err(other) => Err(PeerDeviceError::Transport(other.to_string())),
        }
    }

    fn relay_target(&self, host_id: &str) -> Option<(String, String)> {
        let reg = Arc::clone(&self.registry);
        let host_id = host_id.to_string();
        block_on_peer(async move { reg.relay_target(&host_id).await })?
            .ok()
            .flatten()
            .map(|t| (t.trust.endpoint, t.credential))
    }

    fn fetch_screenshot(
        &mut self,
        upstream: &DeviceHubUpstream,
        route: &str,
        method: &str,
        body: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let reg = Arc::clone(&self.registry);
        let hosts = self.list_hosts();
        let target_host = hosts
            .into_iter()
            .find(|h| self.relay_target(&h.id).is_some_and(|(endpoint, _)| endpoint.starts_with(&upstream.origin)))
            .ok_or_else(|| "This paired Mac is disabled or unavailable.".to_string())?;
        let parsed_body = body.and_then(|b| std::str::from_utf8(b).ok()).and_then(|s| aiden_json::parse(s).ok());
        let req = aiden_peer::PeerRequest {
            method: Some(method.to_string()),
            path: format!("/simulators/hub{route}"),
            body: parsed_body,
            ..Default::default()
        };
        let opts = aiden_peer::PeerRegistryRequestOptions { binary: true, ..Default::default() };
        let response = block_on_peer(async move { reg.request(&target_host.id, req, None, opts).await })
            .ok_or_else(|| "The paired Mac could not be reached.".to_owned())?;
        match response {
            Ok(aiden_peer::PeerRegistryResponse::Binary(bin)) => Ok(bin.data),
            Ok(_) => Err("Unexpected screenshot response from paired Mac.".to_string()),
            Err(err) => Err(err.to_string()),
        }
    }
}

struct DesktopDevicePeerService {
    inner: Mutex<PeerDevices<DesktopPeerRegistryPort>>,
}

impl DesktopDevicePeerService {
    fn new(registry: Arc<aiden_peer::PeerHostRegistry>) -> Self {
        Self { inner: Mutex::new(PeerDevices::new(DesktopPeerRegistryPort { registry })) }
    }
}

impl DevicePeerService for DesktopDevicePeerService {
    fn hosts(&self) -> Vec<DevicePeerHost> {
        self.inner.lock().map(|g| g.hosts()).unwrap_or_default()
    }

    fn list(&self, host_id: &str) -> Result<Option<PeerSimulatorListing>, PeerDeviceError> {
        let mut guard = self.inner.lock().map_err(|_| PeerDeviceError::Transport("peer lock poisoned".into()))?;
        guard.list(host_id)
    }

    fn open(&self, host_id: &str, device_id: &str) -> Result<PeerSimulator, PeerDeviceError> {
        let mut guard = self.inner.lock().map_err(|_| PeerDeviceError::Transport("peer lock poisoned".into()))?;
        guard.open(host_id, device_id)
    }

    fn shutdown(&self, host_id: &str, device_id: &str) -> Result<(), PeerDeviceError> {
        let mut guard = self.inner.lock().map_err(|_| PeerDeviceError::Transport("peer lock poisoned".into()))?;
        guard.shutdown(host_id, device_id)
    }

    fn settings(&self, host_id: &str, device_id: &str) -> Result<DeviceSettings, PeerDeviceError> {
        let mut guard = self.inner.lock().map_err(|_| PeerDeviceError::Transport("peer lock poisoned".into()))?;
        guard.settings(host_id, device_id)
    }

    fn action(&self, host_id: &str, input: &DeviceActionInput) -> Result<DeviceSettings, PeerDeviceError> {
        let mut guard = self.inner.lock().map_err(|_| PeerDeviceError::Transport("peer lock poisoned".into()))?;
        guard.action(host_id, input)
    }

    fn screenshot(&self, host_id: &str, device_id: &str, platform: DevicePlatform) -> Result<Vec<u8>, String> {
        let mut guard = self.inner.lock().map_err(|_| "peer lock poisoned".to_string())?;
        guard.screenshot(host_id, device_id, platform)
    }

    fn upstream_origin(&self, host_id: &str) -> Option<String> {
        self.inner.lock().ok().and_then(|g| g.upstream(host_id).map(|u| u.origin))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_characters_become_us_keyboard_presses() {
        let (down, up) = (|usage| ios_key_packet("down", usage), |usage| ios_key_packet("up", usage));
        assert_eq!(key_packets("text:a"), vec![down(0x04), up(0x04)]);
        // A capital and a shifted symbol hold Shift around their key.
        assert_eq!(key_packets("text:B"), vec![down(0xe1), down(0x05), up(0x05), up(0xe1)]);
        assert_eq!(key_packets("text:?"), vec![down(0xe1), down(0x38), up(0x38), up(0xe1)]);
        assert_eq!(key_packets("text:)"), vec![down(0xe1), down(0x27), up(0x27), up(0xe1)]);
        assert_eq!(key_packets("text:1 "), vec![down(0x1e), up(0x1e), down(0x2c), up(0x2c)]);
        assert_eq!(key_packets("ArrowUp"), vec![down(0x52), up(0x52)]);
        assert!(key_packets("text:é").is_empty());
    }

    #[test]
    fn the_next_frame_waits_for_the_one_being_decoded() {
        let mailbox = Arc::new(Mailbox::default());
        let canvas = Canvas::new(&mailbox);
        drop(mailbox.take());
        let frame = |shade| LiveFrame { width: 200, height: 400, rgba: vec![shade; 200 * 400 * 4].into() };
        assert!(canvas.present(&frame(10)));
        // A second frame would cancel the first one's decode, so it is refused until that ends.
        canvas.idle.store(false, Ordering::SeqCst);
        assert!(!canvas.present(&frame(20)));
        for _ in 0..500 {
            if mailbox.take().decoded {
                canvas.idle.store(true, Ordering::SeqCst);
                assert_eq!(canvas.image.pixels().size(), (200, 400));
                assert!(canvas.present(&frame(30)));
                return;
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
        panic!("the decoded frame never woke the app");
    }
}
