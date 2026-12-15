//! Desktop wiring for Simulators & Devices (`aiden-devices` + `aiden-feature-devices`).
//!
//! Owns the real [`DeviceService`] runtime for this app: consent, host lifecycle, simctl/adb/hub,
//! peer devices, SSH hosts, sessions, screenshots and sharing. Production ports spawn real
//! binaries only on explicit user or agent action; tests inject fakes through
//! [`set_test_ports_factory`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, Platform, SystemClock};
use aiden_devices::client::ax::AxNode;
use aiden_devices::client::{DeviceControlsState, FoldState, hid_usage_for_code};
use aiden_devices::device_runtime::{
    DevicePeerService, DeviceRecorderPort, DeviceService, DeviceServicePorts, DeviceServiceView,
    register_shared_device_service, unregister_shared_device_service,
};
use aiden_devices::device_stream::{
    MjpegFrameParser, StreamHttpConnection, WsClient, WsMessage, decode_jpeg_frame, device_hub_url,
    ios_display_rotation, ios_hardware_keyboard_packet, ios_key_packet, ios_multi_touch_packet, ios_raw_point,
    ios_touch_packet, parse_ios_screen_config,
};
use aiden_devices::feature_flag::{DEVICES_FEATURE_FLAG, is_devices_enabled};
use aiden_devices::peer_devices::{
    DeviceHubUpstream, DevicePeerHost, PeerDeviceError, PeerDevices, PeerRegistryPort, PeerSimulator,
    PeerSimulatorListing,
};
use aiden_devices::shared::device_ssh_hosts::{
    SshDeviceHostConfig, SshDeviceHostDraft, new_ssh_device_host_id, validate_ssh_device_host_draft,
};
use aiden_devices::shared::devices::{
    DeviceActionInput, DeviceConsentKind, DeviceHostKind, DeviceHostStatus, DevicePlatform, DeviceServiceState,
    DeviceSessionOpenedBy, DeviceSettings, LOCAL_DEVICE_HOST_ID,
};
use aiden_devices::shared::{
    DeviceRecordingInfo, DeviceRecordingStatus, DeviceRecordingStopReason, device_capture_file_name,
};
use aiden_feature_devices::{
    DEVICE_MINI_PLAYER_CHROME_HEIGHT, DeviceMiniPlayerRect, DevicesCommand, DevicesHost, DevicesUiState,
    HostMaintenanceUi, SshHostRowState, ViewerStreamStatus, device_mini_player, device_mini_player_source,
    devices_panel, floating_device_kind, simulator_settings, simulator_ssh_hosts_section_with_host,
};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, text};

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
/// How often a running recording is looked at for its elapsed time and its end.
const RECORDING_WATCH_INTERVAL: Duration = Duration::from_millis(250);
/// How long quitting waits for the hub, the agent daemon and recorders to stop.
const QUIT_TIMEOUT: Duration = Duration::from_secs(10);

/// What a finished job does on the UI thread.
type Completion = Box<dyn FnOnce(&mut App, &mut Tx) + Send>;
type DeviceJob = Box<dyn FnOnce(&mut DeviceService) -> Completion + Send>;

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
}

/// One input message for a session's WebSocket input worker.
enum StreamInput {
    Pointer { phase: String, x: f64, y: f64, second: Option<(f64, f64)> },
    Key { code: String },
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
fn device_worker(service: &Mutex<DeviceService>, jobs: &Receiver<DeviceJob>, mailbox: &Mailbox) {
    while let Ok(job) = jobs.recv() {
        if mailbox.closing.load(Ordering::SeqCst) {
            return;
        }
        let mut service = service.lock().unwrap_or_else(PoisonError::into_inner);
        let completion = job(&mut service);
        let snapshot = service.state().clone();
        drop(service);
        mailbox.post(|updates| {
            updates.done.push(completion);
            updates.snapshot = Some(snapshot);
        });
    }
}

/// Desktop state for the Devices feature.
pub struct DesktopDevicesState {
    pub enabled_by_flag: bool,
    pub host_platform: String,
    pub service: Arc<Mutex<DeviceService>>,
    /// The service's state without waiting for the job that holds it.
    view: Arc<DeviceServiceView>,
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
        let mut using_production_ports = false;
        let service = TEST_PORTS_FACTORY.with(|slot| slot.borrow().clone()).map_or_else(
            || {
                using_production_ports = true;
                let clock = SystemClock::new();
                let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.now_ms());
                DeviceService::production(
                    ssh_store_dir.clone(),
                    enabled_by_flag,
                    &host_platform,
                    env_map,
                    Some(paths.home.clone()),
                    now,
                )
            },
            |factory| {
                let ports = factory(&ssh_store_dir, env);
                DeviceService::new(ssh_store_dir.clone(), enabled_by_flag, ports)
            },
        );
        let mailbox = Arc::new(Mailbox::default());
        let mut service = service;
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
        let mut state = Self {
            enabled_by_flag,
            host_platform,
            service,
            view,
            service_state: None,
            ui: DevicesUiState::default(),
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
            let (service, mailbox) = (Arc::clone(&self.service), Arc::clone(&self.mailbox));
            std::thread::spawn(move || device_worker(&service, &queue, &mailbox));
            jobs
        });
        let job: DeviceJob = Box::new(move |service| {
            let result = job(service);
            Box::new(move |app, tx| then(app, result, tx))
        });
        let _ignored = jobs.send(job);
    }

    /// [`Self::run`] for work whose only outcome to show is an error.
    fn run_or_notice<R: Send + 'static>(
        &mut self,
        job: impl FnOnce(&mut DeviceService) -> Result<R, String> + Send + 'static,
    ) {
        self.run(job, |app, result, _tx| app.devices.ui.notice = result.err());
    }

    /// Follows a recording until it ends (`onRecordings`): the cap, a quit or a crash of the
    /// recorder ends it without anyone pressing Stop.
    fn watch_recording(&self, recorder: Arc<dyn DeviceRecorderPort>, id: String) {
        let mailbox = Arc::clone(&self.mailbox);
        std::thread::spawn(move || {
            let (_open, pause) = std::sync::mpsc::channel::<()>();
            while !mailbox.closing.load(Ordering::SeqCst) {
                let info = recorder.list().into_iter().find(|info| info.id == id);
                let running = info.as_ref().is_some_and(|info| {
                    matches!(info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping)
                });
                let id = id.clone();
                mailbox.post(move |updates| {
                    updates.done.push(Box::new(move |app, tx| app.on_device_recording(&id, info, tx)));
                });
                if !running || pause.recv_timeout(RECORDING_WATCH_INTERVAL) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
    }

    /// Wires the desktop's [`aiden_peer::PeerHostRegistry`] into the production [`DeviceService`]
    /// so paired Macs appear as remote device hosts. No-op when test ports are injected.
    pub fn attach_peers(&mut self, registry: Arc<aiden_peer::PeerHostRegistry>) {
        if !self.using_production_ports {
            return;
        }
        let adapter: Arc<dyn DevicePeerService> = Arc::new(DesktopDevicePeerService::new(registry));
        self.with_service(|s| s.set_peers(Some(adapter)));
    }

    pub fn devices_enabled(&self) -> bool {
        self.enabled_by_flag
    }

    /// Shows `snapshot` in the Devices tab and Settings → Simulator.
    fn apply_snapshot(&mut self, snapshot: DeviceServiceState) {
        self.agent_path_pinned = self.view.agent_shim_dir();
        if !self.enabled_by_flag {
            self.service_state = None;
            self.ssh_hosts.clear();
            return;
        }
        let configs: BTreeMap<String, SshDeviceHostConfig> =
            snapshot.ssh_hosts.clone().unwrap_or_default().into_iter().map(|c| (c.id.clone(), c)).collect();
        self.ssh_hosts = snapshot
            .hosts
            .iter()
            .filter(|h| h.kind == DeviceHostKind::Ssh)
            .filter_map(|h| {
                let config = configs.get(&h.id).cloned()?;
                Some(SshHostRowState {
                    config,
                    status: h.status,
                    error: if h.status == DeviceHostStatus::Error { h.detail.clone() } else { None },
                    last_check_message: None,
                    tools: h.tools.clone(),
                    updates: vec![],
                    maintenance: HostMaintenanceUi::default(),
                })
            })
            .collect();
        self.service_state = Some(snapshot);
    }

    /// Uses the service on this thread: only for startup wiring, before any job can hold it.
    fn with_service<R>(&mut self, f: impl FnOnce(&mut DeviceService) -> R) -> R {
        let (result, snapshot) = {
            let mut service = self.service.lock().unwrap_or_else(PoisonError::into_inner);
            (f(&mut service), service.state().clone())
        };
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
}

impl DesktopDevicesState {
    /// Closes a deleted chat's simulator sessions, live streams and recordings (`closeChat`,
    /// `discardForChat`). Simulators keep running. The sessions go at once; the service follows
    /// when its current job ends.
    pub fn close_chat(&mut self, chat_id: &str) {
        if let Some(state) = &mut self.service_state {
            state.sessions.retain(|session| session.chat_id != chat_id);
        }
        self.sync_streams();
        let chat_id = chat_id.to_owned();
        self.run(
            move |s| {
                s.close_chat(&chat_id);
                if let Some(recorder) = s.recorder() {
                    for info in recorder.list().into_iter().filter(|info| info.chat_id == chat_id) {
                        recorder.discard(&info.id);
                    }
                }
            },
            |_, (), _| {},
        );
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
        let desired: HashSet<SessionKey> =
            in_tab.into_iter().chain(floating).filter(|key| streams(key)).cloned().collect();

        self.streams.retain(|key, stream| {
            let keep = desired.contains(key);
            stream.stop.fetch_or(!keep, Ordering::SeqCst);
            keep
        });
        self.last_frames.retain(|key, _| desired.contains(key));
        self.links.retain(|key, _| desired.contains(key));
        for key in desired {
            let (service, mailbox) = (&self.service, &self.mailbox);
            self.streams.entry(key).or_insert_with_key(|key| {
                spawn_stream_session(Arc::clone(service), Arc::clone(mailbox), &key.0, &key.1)
            });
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
        for (key, frame) in frames {
            if self.streams.contains_key(&key) {
                self.frame_due |= self.ui.selected_session.as_ref() == Some(&key);
                self.links.entry(key.clone()).or_insert(blank).status = ViewerStreamStatus::Live;
                self.last_frames.insert(key, frame);
            }
        }
        for update in stream {
            let (StreamUpdate::Status { key, .. } | StreamUpdate::InputConnected { key, .. }) = &update;
            if !self.streams.contains_key(key) {
                continue;
            }
            let link = self.links.entry(key.clone()).or_insert(blank);
            match update {
                StreamUpdate::Status { status, .. } => link.status = status,
                StreamUpdate::InputConnected { connected, .. } => link.input_connected = connected,
            }
        }
        let Some(link) = self.ui.selected_session.as_ref().and_then(|key| self.links.get(key)).copied() else {
            return false;
        };
        let before = (self.ui.stream_status, self.ui.input_connected);
        (self.ui.stream_status, self.ui.input_connected) = (link.status, link.input_connected);
        before != (link.status, link.input_connected)
    }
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

    /// A URL on the loopback proxy with a fresh grant; `None` while streaming is off or stopped.
    fn url(&self, path: &str, websocket: bool) -> Option<String> {
        let grant = self.service.lock().unwrap_or_else(PoisonError::into_inner).stream_grant().ok()?;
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
            return if refused { StreamEnd::Refused } else { StreamEnd::Lost };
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
                    self.rotation.store(ios_display_rotation(&config), Ordering::SeqCst);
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
        }
    }
}

fn spawn_stream_session(
    service: Arc<Mutex<DeviceService>>,
    mailbox: Arc<Mailbox>,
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
        rotation: std::sync::atomic::AtomicI32::new(0),
    });
    let video = Arc::clone(&worker);
    std::thread::spawn(move || video.run_video());
    std::thread::spawn(move || worker.run_input(&commands));
    StreamSession { stop, input }
}

impl Drop for DesktopDevicesState {
    /// App quit: the hub, the agent daemon, SSH tunnels and recorders end with the app.
    fn drop(&mut self) {
        self.mailbox.closing.store(true, Ordering::SeqCst);
        for (_, stream) in self.streams.drain() {
            stream.stop.store(true, Ordering::SeqCst);
        }
        self.jobs = None;
        unregister_shared_device_service(&self.service);
        let (stopped, wait) = std::sync::mpsc::channel();
        let service = Arc::clone(&self.service);
        std::thread::spawn(move || {
            service.lock().unwrap_or_else(PoisonError::into_inner).stop();
            let _ignored = stopped.send(());
        });
        let _ignored = wait.recv_timeout(QUIT_TIMEOUT);
    }
}

/// Applies what the device threads finished since the last frame. Returns whether anything changed.
pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let updates = app.devices.mailbox.take();
    let mut changed = updates.snapshot.is_some() || !updates.done.is_empty() || updates.decoded;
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
    app.devices.sync_streams();
    changed | app.devices.present_frame()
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

    /// Every device command runs on the device worker; its result comes back through [`poll`].
    fn on_device_command(&mut self, command: DevicesCommand, tx: &mut Tx) {
        match command {
            DevicesCommand::Refresh => {
                self.devices.ui.load_error = None;
                self.devices.run_or_notice(|s| Ok(s.refresh()));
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
            }
            DevicesCommand::OpenDevice { host_id, device_id } => {
                let chat_id = self.device_chat_id();
                let opened_for = chat_id.clone();
                self.devices.ui.notice = None;
                self.devices.run(
                    move |s| s.open(&chat_id, &host_id, &device_id, DeviceSessionOpenedBy::User),
                    move |app, opened, _tx| match opened {
                        Ok(session) => {
                            if app.device_chat_id() != opened_for {
                                return;
                            }
                            let key = (session.host_id, session.device_id);
                            let ui = &mut app.devices.ui;
                            ui.can_float = true;
                            if ui.auto_show_floating {
                                ui.floating_session = Some(key.clone());
                            }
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
                self.devices.ui.floating_session = Some(key.clone());
                self.devices.show_session(Some(key));
            }
            DevicesCommand::HideFloating { .. } => {
                self.devices.ui.floating_session = None;
            }
            DevicesCommand::DockSession { host_id, device_id } => {
                self.devices.ui.floating_session = None;
                self.devices.show_session(Some((host_id, device_id)));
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
                        let png = s.screenshot(&host_id, &device_id)?;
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
                self.devices.run(
                    move |s| s.screenshot(&host_id, &device_id),
                    move |app, png, tx| match png {
                        Ok(png) => save_capture(name, "png", tx, move |app, path| {
                            let Some(path) = path else { return };
                            match std::fs::write(&path, &png) {
                                Ok(()) => app.device_capture_saved(&path),
                                Err(error) => app.toast_error_now(&error.to_string(), None),
                            }
                        }),
                        Err(error) => app.devices.ui.notice = Some(error),
                    },
                );
            }
            DevicesCommand::ToggleRecording { host_id, device_id } => {
                if let Some(recording_id) = self.devices.active_recording_id.clone() {
                    self.devices
                        .run_or_notice(move |s| s.stop_recording(&recording_id, DeviceRecordingStopReason::User));
                    return;
                }
                let chat_id = self.device_chat_id();
                self.devices.run(
                    move |s| Ok((s.start_recording(&chat_id, &host_id, &device_id)?, s.recorder())),
                    |app, started: Result<_, String>, _tx| match started {
                        Ok((info, recorder)) => {
                            app.devices.active_recording_id = Some(info.id.clone());
                            app.devices.ui.recording = true;
                            app.devices.ui.recording_started_ms = Some(info.started_at);
                            app.devices.recording_elapsed_secs = Some(0);
                            if let Some(recorder) = recorder {
                                app.devices.watch_recording(recorder, info.id);
                            }
                        }
                        Err(error) => app.devices.ui.notice = Some(error),
                    },
                );
            }
            DevicesCommand::ConnectSshHost { host_id } | DevicesCommand::StartHost { host_id } => {
                self.devices.run_or_notice(move |s| s.start_host(&host_id));
            }
            DevicesCommand::DisconnectSshHost { host_id } => {
                self.devices.run_or_notice(move |s| s.close_host_ssh(&host_id));
            }
            DevicesCommand::RemoveHelpers { host_id } => match host_id {
                None => {
                    // Removing turns streaming off, for the job that is running too.
                    if self.devices.enabled_by_flag {
                        self.devices.view.begin_revoke(DeviceConsentKind::Streaming);
                    }
                    self.devices.run_or_notice(DeviceService::remove_tools);
                }
                Some(_) => self.devices.ui.notice = Some("Remove helpers on that Mac itself.".to_owned()),
            },
            DevicesCommand::PruneHelpers { host_id } => match host_id {
                None => self.devices.run_or_notice(DeviceService::prune_tools),
                Some(_) => self.devices.ui.notice = Some("Remove helpers on that Mac itself.".to_owned()),
            },
            DevicesCommand::UpdateTool { host_id, tool } => {
                let host_id = host_id.unwrap_or_else(|| LOCAL_DEVICE_HOST_ID.to_string());
                let tool = if tool == "agent" {
                    aiden_devices::shared::devices::DeviceToolId::Agent
                } else {
                    aiden_devices::shared::devices::DeviceToolId::Hub
                };
                self.devices.run_or_notice(move |s| s.update_tool(&host_id, tool));
            }
            DevicesCommand::InspectTools => self.devices.run_or_notice(|s| Ok(s.inspect_tools())),
            DevicesCommand::SaveSshHost { mut draft } => {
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
                self.devices.run(
                    move |s| s.save_ssh_host(config),
                    |app, saved, _tx| match saved {
                        Ok(_) => {
                            app.devices.ui.ssh_editor = Default::default();
                            app.devices.ui.notice = None;
                        }
                        Err(error) => app.devices.ui.ssh_editor.error = Some(error),
                    },
                );
            }
            DevicesCommand::RemoveSshHost { host_id } => self.devices.run(
                move |s| s.remove_ssh_host(&host_id),
                |app, removed, _tx| match removed {
                    Ok(_) => {
                        app.devices.ui.ssh_editor.remove_confirm = None;
                        app.devices.ui.ssh_editor.menu_for = None;
                    }
                    Err(error) => app.devices.ui.ssh_editor.error = Some(error),
                },
            ),
            DevicesCommand::TestSshHost { draft } => {
                let config = match validate_ssh_device_host_draft(&draft) {
                    Ok(config) => config,
                    Err(errors) => {
                        self.devices.ui.ssh_editor.error = Some(first_ssh_draft_error(errors));
                        return;
                    }
                };
                self.devices.ui.ssh_editor.test_message = None;
                self.devices.run(
                    move |s| s.test_ssh_host(&config),
                    |app, check, _tx| {
                        app.devices.ui.ssh_editor.test_message =
                            Some(aiden_devices::shared::device_ssh_hosts::describe_device_host_check(&check));
                    },
                );
            }
            DevicesCommand::SetAxOverlay { host_id, device_id, enabled } => {
                self.devices.ui.ax_overlay_enabled = enabled;
                self.devices.ax_elements.clear();
                self.devices.ui.notice = None;
                if enabled {
                    self.devices.run(
                        move |s| s.ax_nodes(&host_id, &device_id),
                        |app, nodes, _tx| match nodes {
                            // Turned off again while the tree was being read.
                            Ok(_) if !app.devices.ui.ax_overlay_enabled => {}
                            Ok(nodes) => {
                                app.devices.ui.notice =
                                    Some(aiden_feature_devices::ax_overlay_status_text(false, nodes.len(), None));
                                app.devices.ax_elements = nodes;
                            }
                            Err(error) => app.devices.ui.notice = Some(error),
                        },
                    );
                }
            }
            DevicesCommand::ToggleLog { host_id, device_id } => {
                self.devices.ui.log_open = !self.devices.ui.log_open;
                if self.devices.ui.log_open {
                    self.devices.ui.log_filter = rune::TextEdit::new("");
                }
                if self.devices.ui.log_open {
                    self.devices.run(
                        move |s| s.event_log(&host_id, &device_id),
                        |app, lines, _tx| match lines {
                            Ok(lines) => app.devices.event_log = lines,
                            Err(error) => app.devices.ui.notice = Some(error),
                        },
                    );
                }
            }
            DevicesCommand::ClearLog => {
                self.devices.event_log.clear();
            }
            DevicesCommand::PasteText { host_id, device_id, text } => {
                if text.is_empty() {
                    self.toast_error_now("The clipboard has no text.", None);
                    return;
                }
                let on_clipboard = self.devices.device_noun(&host_id, &device_id) == "simulator";
                let pasted = text.clone();
                self.devices.run(
                    move |s| s.paste_text(&host_id, &device_id, &text),
                    move |app, result, _tx| match result {
                        Ok(_) => {
                            app.devices.pasted_texts.push(pasted);
                            // The Cmd+V that follows on iOS needs the input socket, which this build lacks.
                            app.devices.ui.notice = on_clipboard
                                .then(|| "The text is on the simulator's clipboard. Paste it there.".to_owned());
                        }
                        Err(error) => app.toast_error_now(&error, None),
                    },
                );
            }
            DevicesCommand::CopyText { host_id, device_id } => {
                let noun = self.devices.device_noun(&host_id, &device_id);
                self.devices.run(
                    move |s| s.copy_text(&host_id, &device_id),
                    move |app, result, tx| match result {
                        Ok(text) => {
                            let copied = format!("Copied {} from the {noun}.", size_label(text.len()));
                            tx.copy(text);
                            app.toast_now(aiden_ui::toast::ToastKind::Success, &copied, None);
                        }
                        Err(error) => app.toast_error_now(&error, None),
                    },
                );
            }
            DevicesCommand::SetAndroidFold { host_id, device_id, posture } => self.devices.run(
                move |s| s.set_android_fold(&host_id, &device_id, &posture),
                |app, fold, _tx| match fold {
                    Ok(fold) => app.devices.android_fold = Some(fold),
                    Err(error) => app.devices.ui.notice = Some(error),
                },
            ),
            DevicesCommand::EraseDevice { host_id, device_id } => {
                self.devices.ui.erase_confirm = None;
                let erased = device_id.clone();
                let offer = (host_id.clone(), device_id.clone());
                self.devices.run(
                    move |s| s.erase_device(&host_id, &device_id),
                    move |app, result, _tx| match result {
                        Ok(_) => {
                            app.devices.erased_devices.push(erased);
                            app.devices.ui.erase_offer = Some(offer);
                        }
                        Err(error) => app.devices.ui.notice = Some(error),
                    },
                );
            }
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

    /// `DeviceService.reveal`: an agent opened or closed a device for `chat_id`.
    fn on_device_reveal(&mut self, chat_id: &str, target: Option<(String, String)>, tx: &mut Tx) {
        if !self.devices.devices_enabled() {
            return;
        }
        let active = self.device_chat_id();
        match target {
            Some((host_id, device_id)) => {
                if active != chat_id {
                    return;
                }
                let key = (host_id.clone(), device_id.clone());
                self.devices.ui.ax_overlay_enabled = false;
                let devices_tab = crate::environment_ui::EnvironmentTab::Devices;
                let showing_devices = self.environment_ui.tools_open && self.environment_ui.active_tab == devices_tab;
                // A closed panel (or another tool tab) floats the device over its chat.
                self.devices.ui.floating_session = (!showing_devices).then(|| key.clone());
                self.devices.show_session(Some(key));
            }
            None => {
                if active == chat_id {
                    self.devices.ui.floating_session = None;
                    self.devices.show_session(None);
                }
            }
        }
        let _ = tx;
    }

    fn set_device_consent(&mut self, kind: DeviceConsentKind, granted: bool) {
        // Turning access off holds for agents and paired devices now, not after the running job.
        if !granted && self.devices.enabled_by_flag {
            self.devices.view.begin_revoke(kind);
        }
        self.devices.run_or_notice(move |s| if granted { s.grant_consent(kind) } else { s.revoke_consent(kind) });
    }

    fn device_capture_name(&self, host_id: &str, device_id: &str, at_ms: i64, extension: &str) -> String {
        let at = crate::turns::tools::local_timestamp(at_ms);
        device_capture_file_name(&self.devices.device_name(host_id, device_id), at, extension)
    }

    /// `toast.success(`Saved ${fileName}.`)`.
    fn device_capture_saved(&mut self, path: &Path) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.toast_now(aiden_ui::toast::ToastKind::Success, &format!("Saved {name}."), Some(&path.to_string_lossy()));
    }

    /// One look at the running recording: its elapsed time, or what became of it.
    fn on_device_recording(&mut self, id: &str, info: Option<DeviceRecordingInfo>, tx: &mut Tx) {
        if self.devices.active_recording_id.as_deref() != Some(id) {
            return;
        }
        if let Some(info) = &info
            && matches!(info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping)
        {
            let elapsed = info.stopped_at.unwrap_or_else(|| self.now()) - info.started_at;
            self.devices.recording_elapsed_secs = u32::try_from(elapsed / 1000).ok().or(Some(0));
            return;
        }
        self.devices.active_recording_id = None;
        self.devices.ui.recording = false;
        self.devices.ui.recording_started_ms = None;
        self.devices.recording_elapsed_secs = None;
        // `None`: discarded with its device or by the app closing.
        let Some(info) = info else { return };
        let id = info.id.clone();
        if info.status == DeviceRecordingStatus::Failed {
            self.toast_error_now(info.error.as_deref().unwrap_or("The recording failed."), None);
            self.devices.run(move |s| s.discard_recording(&id), |_, (), _| {});
            return;
        }
        if info.reason == Some(DeviceRecordingStopReason::MaxDuration) {
            let minutes = (info.ends_by - info.started_at + 30_000) / 60_000;
            let stopped = format!("The recording stopped at {minutes} minutes.");
            self.toast_now(aiden_ui::toast::ToastKind::Normal, &stopped, None);
        }
        let name = self.device_capture_name(&info.host_id, &info.device_id, info.started_at, "mp4");
        save_capture(name, "mp4", tx, move |app, path| {
            let destination = path.clone();
            app.devices.run(
                move |s| s.save_recording(&id, destination.as_deref()),
                move |app, saved, _tx| match (saved, path) {
                    (Ok(true), Some(path)) => app.device_capture_saved(&path),
                    (Ok(_), _) => {}
                    (Err(error), _) => app.toast_error_now(&error, None),
                },
            );
        });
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
        let closed = (host_id.clone(), device_id.clone());
        self.devices.run(
            move |s| s.close(&chat_id, &host_id, &device_id, shutdown),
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
                }
                if ui.selected_session.as_ref() == Some(&closed) {
                    app.devices.show_session(None);
                }
            },
        );
    }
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
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(devices_panel(s));

    if let Some(notice) = &s.devices.ui.notice {
        let (p, t, _) = kit(s);
        root = root.child(rune::row().px(12.0).child(rune::text(notice.clone()).font(t.small).color(p.text2)));
    }

    if s.devices.ui.log_open && !s.devices.event_log.is_empty() {
        let (p, t, _) = kit(s);
        let is_android = s.devices.ui.selected_session.as_ref().is_some_and(|(hid, did)| {
            s.devices.service_state.as_ref().is_some_and(|st| {
                st.devices.iter().any(|d| &d.host_id == hid && &d.id == did && d.platform == DevicePlatform::Android)
            })
        });
        let label = if is_android { "Emulator logcat" } else { "Simulator events" };
        let filter = s.devices.ui.log_filter.text.to_lowercase();
        let filtered: Vec<&String> = s
            .devices
            .event_log
            .iter()
            .filter(|line| filter.is_empty() || line.to_lowercase().contains(&filter))
            .take(200)
            .collect();
        let mut log_box = col().key("device-event-log").role("log").label(label).px(12.0).gap(4.0).child(
            aiden_ui::components::field::input::<App>(
                "device-log-filter",
                "Filter events",
                &s.devices.ui.log_filter,
                |s| &mut s.devices.ui.log_filter,
                "Filter events",
                (false, false),
                aiden_ui::components::field::Focus::<App> { focused: false, set: |_, _| {} },
                &p,
                &t,
            ),
        );
        for (index, line) in filtered.into_iter().enumerate() {
            log_box = log_box.child(
                rune::text(line.clone())
                    .key(format!("device-log-line-{index}"))
                    .role("listitem")
                    .font(t.small)
                    .color(p.text2),
            );
        }
        root = root.child(log_box);
    }

    if let Some((host_id, device_id)) = s.devices.ui.shutdown_confirm.clone() {
        let (p, t, motion) = kit(s);
        let reduced = motion.reduced;
        let name = s
            .devices
            .service_state
            .as_ref()
            .and_then(|st| st.devices.iter().find(|d| d.id == device_id).map(|d| d.name.clone()))
            .unwrap_or_else(|| device_id.clone());
        let h_confirm = host_id.clone();
        let d_confirm = device_id.clone();
        root = root.child(
            col()
                .key("device-shutdown-dialog")
                .role("alertdialog")
                .label(format!("Shut down {name}?"))
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .child(text(format!("Shut down {name}?")).font(t.small).color(p.text))
                .child(
                    rune::row()
                        .gap(8.0)
                        .child(
                            aiden_ui::components::button::Button::<App>::new("shutdown-cancel", "Cancel")
                                .variant(aiden_ui::components::button::Variant::Muted)
                                .size(aiden_ui::components::button::Size::Small)
                                .reduced(reduced)
                                .on_press(|s: &mut App, _tx| {
                                    s.devices.ui.shutdown_confirm = None;
                                })
                                .build(&p, &t),
                        )
                        .child(
                            aiden_ui::components::button::Button::<App>::new("shutdown-confirm", "Shut down")
                                .variant(aiden_ui::components::button::Variant::Destructive)
                                .size(aiden_ui::components::button::Size::Small)
                                .reduced(reduced)
                                .on_press(move |s: &mut App, tx| {
                                    s.devices.ui.shutdown_confirm = None;
                                    s.on_device_command(
                                        DevicesCommand::ShutdownSession {
                                            host_id: h_confirm.clone(),
                                            device_id: d_confirm.clone(),
                                        },
                                        tx,
                                    );
                                })
                                .build(&p, &t),
                        ),
                ),
        );
    }

    if s.devices.ui.erase_confirm.is_some() {
        let (p, t, motion) = kit(s);
        let reduced = motion.reduced;
        let (host_id, device_id) = s.devices.ui.erase_confirm.clone().unwrap_or_default();
        let name = s
            .devices
            .service_state
            .as_ref()
            .and_then(|st| st.devices.iter().find(|d| d.id == device_id).map(|d| d.name.clone()))
            .unwrap_or_else(|| device_id.clone());
        let cancel_key = "device-erase-cancel".to_string();
        let confirm_key = "device-erase-confirm".to_string();
        let confirm_row = rune::row()
            .gap(8.0)
            .child(
                aiden_ui::components::button::Button::<App>::new(cancel_key, "Cancel")
                    .variant(aiden_ui::components::button::Variant::Muted)
                    .size(aiden_ui::components::button::Size::Small)
                    .reduced(reduced)
                    .on_press(|s: &mut App, _tx| {
                        s.devices.ui.erase_confirm = None;
                    })
                    .build(&p, &t),
            )
            .child(
                aiden_ui::components::button::Button::<App>::new(confirm_key, "Erase device")
                    .variant(aiden_ui::components::button::Variant::Destructive)
                    .size(aiden_ui::components::button::Size::Small)
                    .reduced(reduced)
                    .on_press(move |s: &mut App, tx| {
                        s.on_device_command(
                            DevicesCommand::EraseDevice { host_id: host_id.clone(), device_id: device_id.clone() },
                            tx,
                        );
                    })
                    .build(&p, &t),
            );
        root = root.child(
            col()
                .key("device-erase-dialog")
                .role("alertdialog")
                .label(format!("Erase {name}?"))
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .child(
                    rune::text(format!(
                        "Erase {name}? This removes all its content and settings. It cannot be undone."
                    ))
                    .font(t.small)
                    .color(p.text),
                )
                .child(confirm_row),
        );
    }

    if let Some((host_id, device_id)) = s.devices.ui.erase_offer.clone() {
        let (p, t, motion) = kit(s);
        let reduced = motion.reduced;
        let name = s
            .devices
            .service_state
            .as_ref()
            .and_then(|st| st.devices.iter().find(|d| d.id == device_id).map(|d| d.name.clone()))
            .unwrap_or_else(|| device_id.clone());
        let (boot_h, boot_d) = (host_id.clone(), device_id.clone());
        root = root.child(
            col()
                .key("device-erase-offer")
                .role("dialog")
                .label(format!("{name} was erased"))
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .child(text(format!("{name} was erased. It is shut down.")).font(t.small).color(p.text))
                .child(
                    aiden_ui::components::button::Button::<App>::new("erase-offer-boot", "Boot")
                        .variant(aiden_ui::components::button::Variant::Filled)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press(move |s: &mut App, tx| {
                            s.devices.ui.erase_offer = None;
                            s.on_device_command(
                                DevicesCommand::OpenDevice { host_id: boot_h.clone(), device_id: boot_d.clone() },
                                tx,
                            );
                        })
                        .build(&p, &t),
                ),
        );
    }

    if s.devices.ui.tools_drawer_open {
        let (p, t, motion) = kit(s);
        let reduced = motion.reduced;
        let selected = s.devices.ui.selected_session.clone();
        let platform = selected
            .as_ref()
            .and_then(|(hid, did)| {
                s.devices
                    .service_state
                    .as_ref()?
                    .devices
                    .iter()
                    .find(|d| &d.host_id == hid && &d.id == did)
                    .map(|d| d.platform)
            })
            .unwrap_or(DevicePlatform::Ios);
        let local = selected.as_ref().is_none_or(|(hid, _)| hid == LOCAL_DEVICE_HOST_ID);
        let mut drawer = col().key("device-tools-drawer-wrapper").gap(6.0).child(
            aiden_ui::components::button::Button::<App>::new("close-device-tools", "Close device tools")
                .variant(aiden_ui::components::button::Variant::Muted)
                .size(aiden_ui::components::button::Size::Small)
                .reduced(reduced)
                .on_press(|s: &mut App, tx| {
                    s.devices.ui.tools_drawer_open = false;
                    tx.focus("viewer-tools-toggle", true);
                })
                .build(&p, &t),
        );
        if let Some((hid, did)) = selected.clone() {
            // The React drawer's device settings, location, app and Duo sections are not here: their Rust
            // components draw the controls without handlers, and a dead control is worse than none.
            let mut features = col().key("device-features").gap(8.0);
            let record_label = match s.devices.recording_elapsed_secs {
                Some(secs) => format!("Stop recording {}:{:02}", secs / 60, secs % 60),
                None => "Record".to_owned(),
            };
            let mut tools_row = rune::row()
                .key("device-feature-actions")
                .flex_wrap()
                .gap(6.0)
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-ax-toggle", "Overlay element frames")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press({
                            let (h, d) = (hid.clone(), did.clone());
                            move |s: &mut App, tx| {
                                let next = !s.devices.ui.ax_overlay_enabled;
                                s.on_device_command(
                                    DevicesCommand::SetAxOverlay {
                                        host_id: h.clone(),
                                        device_id: d.clone(),
                                        enabled: next,
                                    },
                                    tx,
                                );
                            }
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-log-toggle", "Event log")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press({
                            let (h, d) = (hid.clone(), did.clone());
                            move |s: &mut App, tx| {
                                s.on_device_command(
                                    DevicesCommand::ToggleLog { host_id: h.clone(), device_id: d.clone() },
                                    tx,
                                );
                            }
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-log-clear", "Clear log")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press(|s: &mut App, tx| {
                            s.on_device_command(DevicesCommand::ClearLog, tx);
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-paste-action", "Paste text to device")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press({
                            let (h, d) = (hid.clone(), did.clone());
                            move |_s: &mut App, tx| {
                                let (h, d) = (h.clone(), d.clone());
                                tx.read_clipboard(move |s: &mut App, content, tx| {
                                    let text = content.text().to_owned();
                                    s.on_device_command(
                                        DevicesCommand::PasteText { host_id: h, device_id: d, text },
                                        tx,
                                    );
                                });
                            }
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-copy-action", "Copy from device")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press({
                            let (h, d) = (hid.clone(), did.clone());
                            move |s: &mut App, tx| {
                                s.on_device_command(
                                    DevicesCommand::CopyText { host_id: h.clone(), device_id: d.clone() },
                                    tx,
                                );
                            }
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-attach-action", "Attach screenshot")
                        .variant(aiden_ui::components::button::Variant::Filled)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press({
                            let (h, d) = (hid.clone(), did.clone());
                            move |s: &mut App, tx| {
                                s.on_device_command(
                                    DevicesCommand::AttachScreenshot { host_id: h.clone(), device_id: d.clone() },
                                    tx,
                                );
                            }
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-save-action", "Save PNG")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press({
                            let (h, d) = (hid.clone(), did.clone());
                            move |s: &mut App, tx| {
                                s.on_device_command(
                                    DevicesCommand::SaveScreenshot {
                                        host_id: h.clone(),
                                        device_id: d.clone(),
                                        filename: "screenshot.png".to_string(),
                                    },
                                    tx,
                                );
                            }
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("feat-record-action", record_label)
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press({
                            let (h, d) = (hid.clone(), did.clone());
                            move |s: &mut App, tx| {
                                s.on_device_command(
                                    DevicesCommand::ToggleRecording { host_id: h.clone(), device_id: d.clone() },
                                    tx,
                                );
                            }
                        })
                        .build(&p, &t),
                );
            if local {
                let (erase_h, erase_d) = (hid.clone(), did.clone());
                tools_row = tools_row.child(
                    aiden_ui::components::button::Button::<App>::new("feat-erase-action", "Erase device")
                        .variant(aiden_ui::components::button::Variant::Destructive)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press(move |s: &mut App, _tx| {
                            s.devices.ui.erase_confirm = Some((erase_h.clone(), erase_d.clone()));
                        })
                        .build(&p, &t),
                );
            }
            features = features.child(tools_row);
            if platform == DevicePlatform::Android {
                let fold_row = rune::row()
                    .key("android-fold-actions")
                    .flex_wrap()
                    .gap(6.0)
                    .child(
                        aiden_ui::components::button::Button::<App>::new("android-fold-flat", "Flat")
                            .variant(aiden_ui::components::button::Variant::Muted)
                            .size(aiden_ui::components::button::Size::Small)
                            .reduced(reduced)
                            .on_press({
                                let (h, d) = (hid.clone(), did.clone());
                                move |s: &mut App, tx| {
                                    s.on_device_command(
                                        DevicesCommand::SetAndroidFold {
                                            host_id: h.clone(),
                                            device_id: d.clone(),
                                            posture: "flat".to_string(),
                                        },
                                        tx,
                                    );
                                }
                            })
                            .build(&p, &t),
                    )
                    .child(
                        aiden_ui::components::button::Button::<App>::new("android-fold-half", "Half fold")
                            .variant(aiden_ui::components::button::Variant::Muted)
                            .size(aiden_ui::components::button::Size::Small)
                            .reduced(reduced)
                            .on_press({
                                let (h, d) = (hid.clone(), did.clone());
                                move |s: &mut App, tx| {
                                    s.on_device_command(
                                        DevicesCommand::SetAndroidFold {
                                            host_id: h.clone(),
                                            device_id: d.clone(),
                                            posture: "half-opened".to_string(),
                                        },
                                        tx,
                                    );
                                }
                            })
                            .build(&p, &t),
                    )
                    .child(
                        aiden_ui::components::button::Button::<App>::new("android-fold-closed", "Folded")
                            .variant(aiden_ui::components::button::Variant::Muted)
                            .size(aiden_ui::components::button::Size::Small)
                            .reduced(reduced)
                            .on_press({
                                let (h, d) = (hid.clone(), did.clone());
                                move |s: &mut App, tx| {
                                    s.on_device_command(
                                        DevicesCommand::SetAndroidFold {
                                            host_id: h.clone(),
                                            device_id: d.clone(),
                                            posture: "closed".to_string(),
                                        },
                                        tx,
                                    );
                                }
                            })
                            .build(&p, &t),
                    );
                features = features.child(fold_row);
            }
            drawer = drawer.child(features);
        }
        root = root.child(drawer);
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
    let editor_draft = s.devices.ui.ssh_editor.open.then(|| draft_from_editor(&s.devices.ui.ssh_editor));
    let install_confirm = s.devices.ui.ssh_editor.install_confirm.clone();
    root = root.child(simulator_ssh_hosts_section_with_host(
        s,
        &p,
        &t,
        streaming_enabled,
        &s.devices.ssh_hosts,
        editor_draft.as_ref(),
        install_confirm.as_deref(),
    ));
    root = root.child(simulator_ssh_hosts_controls(s));
    root
}

fn draft_from_editor(editor: &aiden_feature_devices::SshHostEditorUi) -> SshDeviceHostDraft {
    // A new host's id is made when it is saved; until then any valid id stands in for it.
    let id = editor.editing_id.clone().unwrap_or_else(|| "ssh-000000".to_owned());
    SshDeviceHostDraft {
        id,
        label: editor.name.text.clone(),
        target: editor.target.text.clone(),
        identity_file: editor.identity_file.text.clone(),
        port: editor.port.text.clone(),
    }
}

fn simulator_ssh_hosts_controls(s: &App) -> El {
    let (p, t, motion) = kit(s);
    let reduced = motion.reduced;
    let ui = &s.devices.ui.ssh_editor;
    let mut root = col().key("ssh-hosts-controls").gap(8.0);

    if ui.open {
        let draft = draft_from_editor(ui);
        let validation = validate_ssh_device_host_draft(&draft);
        let title = if ui.editing_id.is_none() { "Add SSH host" } else { "Edit SSH host" };
        let mut dialog = col()
            .key("ssh-host-dialog")
            .role("dialog")
            .label(title)
            .gap(8.0)
            .px(12.0)
            .py(12.0)
            .child(rune::text(title).font(t.strong).color(p.text));
        dialog = dialog.child(rune::row().gap(6.0).child(rune::text("Name").font(t.small).color(p.text2)).child(
            aiden_ui::components::field::input::<App>(
                "ssh-editor-name",
                "Name",
                &ui.name,
                |s| &mut s.devices.ui.ssh_editor.name,
                "Mac mini",
                (false, false),
                aiden_ui::components::field::Focus::<App> { focused: false, set: |_, _| {} },
                &p,
                &t,
            ),
        ));
        let target_invalid = validation.as_ref().is_err_and(|e| e.target.is_some());
        dialog = dialog.child(rune::row().gap(6.0).child(rune::text("SSH target").font(t.small).color(p.text2)).child(
            aiden_ui::components::field::input::<App>(
                "ssh-editor-target",
                "SSH target",
                &ui.target,
                |s| &mut s.devices.ui.ssh_editor.target,
                "user@host or alias",
                (target_invalid, false),
                aiden_ui::components::field::Focus::<App> { focused: false, set: |_, _| {} },
                &p,
                &t,
            ),
        ));
        let identity_invalid = validation.as_ref().is_err_and(|e| e.identity_file.is_some());
        dialog =
            dialog.child(rune::row().gap(6.0).child(rune::text("Identity file").font(t.small).color(p.text2)).child(
                aiden_ui::components::field::input::<App>(
                    "ssh-editor-identity",
                    "Identity file",
                    &ui.identity_file,
                    |s| &mut s.devices.ui.ssh_editor.identity_file,
                    "Optional, e.g. ~/.ssh/id_ed25519",
                    (identity_invalid, false),
                    aiden_ui::components::field::Focus::<App> { focused: false, set: |_, _| {} },
                    &p,
                    &t,
                ),
            ));
        dialog = dialog.child(rune::row().gap(6.0).child(rune::text("Port").font(t.small).color(p.text2)).child(
            aiden_ui::components::field::input::<App>(
                "ssh-editor-port",
                "Port",
                &ui.port,
                |s| &mut s.devices.ui.ssh_editor.port,
                "22",
                (validation.as_ref().is_err_and(|e| e.port.is_some()), false),
                aiden_ui::components::field::Focus::<App> { focused: false, set: |_, _| {} },
                &p,
                &t,
            ),
        ));
        if let Err(errors) = &validation {
            for msg in [&errors.target, &errors.label, &errors.identity_file, &errors.port].into_iter().flatten() {
                dialog = dialog.child(rune::text(msg.clone()).font(t.small).color(p.text));
            }
        }
        if let Some(err) = &ui.error {
            dialog = dialog.child(rune::text(err.clone()).font(t.small).color(p.text));
        }
        if let Some(msg) = &ui.test_message {
            dialog = dialog.child(rune::text(msg.clone()).font(t.small).color(p.text2));
        }
        let valid = validation.is_ok();
        dialog = dialog.child(
            rune::row()
                .gap(6.0)
                .child(
                    aiden_ui::components::button::Button::<App>::new("ssh-editor-save", "Save host")
                        .variant(aiden_ui::components::button::Variant::Filled)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press(|s: &mut App, tx| {
                            let draft = draft_from_editor(&s.devices.ui.ssh_editor);
                            s.on_device_command(DevicesCommand::SaveSshHost { draft }, tx);
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("ssh-editor-test", "Test connection")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .disabled(!valid)
                        .on_press(|s: &mut App, tx| {
                            let draft = draft_from_editor(&s.devices.ui.ssh_editor);
                            s.on_device_command(DevicesCommand::TestSshHost { draft }, tx);
                        })
                        .build(&p, &t),
                )
                .child(
                    aiden_ui::components::button::Button::<App>::new("ssh-editor-cancel", "Cancel")
                        .variant(aiden_ui::components::button::Variant::Muted)
                        .size(aiden_ui::components::button::Size::Small)
                        .reduced(reduced)
                        .on_press(|s: &mut App, _tx| {
                            s.devices.ui.ssh_editor = Default::default();
                        })
                        .build(&p, &t),
                ),
        );
        root = root.child(dialog);
    }

    if let Some(host_id) = ui.remove_confirm.clone() {
        let label = s
            .devices
            .ssh_hosts
            .iter()
            .find(|h| h.config.id == host_id)
            .map(|h| h.config.label.clone())
            .unwrap_or_else(|| host_id.clone());
        let id_for_confirm = host_id.clone();
        root = root.child(
            col()
                .key("ssh-remove-dialog")
                .role("alertdialog")
                .label(format!("Remove {label}?"))
                .gap(6.0)
                .px(12.0)
                .child(rune::text(format!("Remove {label}?")).font(t.strong).color(p.text))
                .child(
                    rune::row()
                        .gap(6.0)
                        .child(
                            aiden_ui::components::button::Button::<App>::new("ssh-remove-confirm", "Remove host")
                                .variant(aiden_ui::components::button::Variant::Destructive)
                                .size(aiden_ui::components::button::Size::Small)
                                .reduced(reduced)
                                .on_press(move |s: &mut App, tx| {
                                    s.on_device_command(
                                        DevicesCommand::RemoveSshHost { host_id: id_for_confirm.clone() },
                                        tx,
                                    );
                                })
                                .build(&p, &t),
                        )
                        .child(
                            aiden_ui::components::button::Button::<App>::new("ssh-remove-cancel", "Cancel")
                                .variant(aiden_ui::components::button::Variant::Muted)
                                .size(aiden_ui::components::button::Size::Small)
                                .reduced(reduced)
                                .on_press(|s: &mut App, _tx| {
                                    s.devices.ui.ssh_editor.remove_confirm = None;
                                })
                                .build(&p, &t),
                        ),
                ),
        );
    }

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
