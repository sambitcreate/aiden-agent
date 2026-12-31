//! Host trait, UI state, and command enum for `aiden-feature-devices`.

use std::collections::BTreeMap;

use aiden_devices::client::{
    AndroidFoldSnapshot, AxRect, DeviceActionSettled, DeviceControls, DeviceEventFeed, DeviceEventLogBuffer,
    DeviceEventLogEntry, DeviceForegroundFeed, DeviceGrantCache, DeviceWorkspaceStore, DuoCommand, DuoControlState,
    DuoScreen, MiniPlayerFrame, MiniPlayerGeometry, MultiTouchGesture, TrackpadPinch,
};
use aiden_devices::device_3d::FrameBlocker;
use aiden_devices::shared::device_ssh_hosts::{DeviceHostCheck, SshDeviceHostDraft};
use aiden_devices::shared::devices::{
    DeviceActionInput, DeviceActionKind, DeviceOrientationValue, DevicePermission, DevicePushPayload,
    DeviceServiceState, DeviceSettings,
};
use aiden_ui::{Pal, Type};
use rune::{TextEdit, Tx};

use crate::features::AxOverlayStatus;

/// Stream connection status shown in the viewer chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewerStreamStatus {
    #[default]
    Connecting,
    Live,
    Reconnecting,
    Offline,
}

impl ViewerStreamStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting…",
            Self::Live => "Live",
            Self::Reconnecting => "Reconnecting…",
            Self::Offline => "Disconnected",
        }
    }
}

/// Maintenance/update progress per host (optional UI state).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostMaintenanceUi {
    pub in_progress: bool,
    pub active_action: Option<String>,
    pub last_error: Option<String>,
}

/// Optional update notice for a helper tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUpdateNotice {
    pub tool: String,
    pub current_version: Option<String>,
    pub target_version: String,
    pub permission_granted: bool,
}

/// Settings → Simulator → SSH hosts editor, dialog, menu and confirmation state.
#[derive(Clone, Default, PartialEq)]
pub struct SshHostEditorUi {
    pub open: bool,
    pub editing_id: Option<String>,
    pub name: TextEdit,
    pub target: TextEdit,
    pub identity_file: TextEdit,
    pub port: TextEdit,
    pub save_attempted: bool,
    pub error: Option<String>,
    /// Host whose row "More" menu is open.
    pub menu_for: Option<String>,
    /// Host waiting for the Remove confirmation dialog.
    pub remove_confirm: Option<String>,
    /// The host is being saved or removed: its dialog waits for the answer.
    pub saving: bool,
    pub test_message: Option<String>,
    pub install_confirm: Option<String>,
    /// The last connection check per host id; an unsaved host's is under the empty id.
    pub checks: BTreeMap<String, DeviceHostCheck>,
}

impl SshHostEditorUi {
    /// Saving or removing failed: the dialog that asked stays open and says why.
    pub fn failed(&mut self, error: String) {
        self.saving = false;
        self.error = Some(error);
    }

    /// What the add and edit dialog holds. A new host's id is made when it is saved; until then any
    /// valid id stands in for it.
    pub fn draft(&self) -> SshDeviceHostDraft {
        SshDeviceHostDraft {
            id: self.editing_id.clone().unwrap_or_else(|| "ssh-000000".to_owned()),
            label: self.name.text.clone(),
            target: self.target.text.clone(),
            identity_file: self.identity_file.text.clone(),
            port: self.port.text.clone(),
        }
    }
}

impl std::fmt::Debug for SshHostEditorUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshHostEditorUi")
            .field("open", &self.open)
            .field("editing_id", &self.editing_id)
            .field("name", &self.name.text)
            .field("target", &self.target.text)
            .field("identity_file", &self.identity_file.text)
            .field("port", &self.port.text)
            .field("save_attempted", &self.save_attempted)
            .field("error", &self.error)
            .field("menu_for", &self.menu_for)
            .field("remove_confirm", &self.remove_confirm)
            .field("test_message", &self.test_message)
            .field("install_confirm", &self.install_confirm)
            .field("checks", &self.checks)
            .finish()
    }
}

/// Transient UI state owned by the host for the Devices tab and mini-player.
#[derive(Debug, Clone, Default)]
pub struct DevicesUiState {
    pub active_chat_id: Option<String>,
    /// Selected session `(host_id, device_id)` or `None` to show the picker.
    pub selected_session: Option<(String, String)>,
    /// Currently floating session `(host_id, device_id)`.
    pub floating_session: Option<(String, String)>,
    pub stream_status: ViewerStreamStatus,
    /// The 3D view is what the stage shows: it is chosen, nothing blocks it, and a frame proved the
    /// stream can be framed. The host draws it into [`DevicesUiState::frame`].
    pub frame_3d_ready: bool,
    /// Why the 3D view cannot show this stream, when it cannot.
    pub frame_blocker: Option<FrameBlocker>,
    /// The 3D body's Magic Keyboard, and whether it is attached; `None` where the model has none.
    pub magic_keyboard: Option<bool>,
    pub can_float: bool,
    pub auto_show_floating: bool,
    pub compact: bool,
    pub load_error: Option<String>,
    pub tools_drawer_open: bool,
    pub log_open: bool,
    pub ax_overlay_enabled: bool,
    pub recording: bool,
    pub maintenance: HostMaintenanceUi,
    pub updates: Vec<ToolUpdateNotice>,
    pub ssh_editor: SshHostEditorUi,
    /// The open "About …" hint of Settings.
    pub open_hint: aiden_ui::info_hint::OpenHint,
    /// Local device waiting for the Erase confirmation dialog.
    pub erase_confirm: Option<(String, String)>,
    /// Open device waiting for the Shut down confirmation dialog.
    pub shutdown_confirm: Option<(String, String)>,
    /// Last status line shown under the viewer or drawer.
    pub notice: Option<String>,
    /// Filter typed into the event log / logcat view.
    pub log_filter: rune::TextEdit,
    /// A just-erased local device waiting for the "Boot" offer dialog: `(host_id, device_id)`.
    pub erase_offer: Option<(String, String)>,
    /// The newest decoded live frame (MJPEG) shown in the viewer and floating player.
    pub frame: Option<rune::Image>,
    /// The frame's pixel size, used for aspect ratio and AX overlay scaling.
    pub frame_size: Option<(u32, u32)>,
    /// Whether the device input socket is connected.
    pub input_connected: bool,
    /// The viewer screen's last laid-out rect `[x, y, w, h]`, in window points.
    pub screen_rect: Option<[f32; 4]>,
    /// The space the viewer screen is fitted into, as last laid out.
    pub stage_rect: Option<[f32; 4]>,
    /// Element under the pointer over the screen (label, role).
    pub ax_hover: Option<(String, String)>,
    /// Where that element is, as the device reports it.
    pub ax_hover_frame: Option<AxRect>,
    /// Active multi-touch indicators (normalized screen coordinates).
    pub touch_dots: Vec<(f64, f64)>,
    /// Recording start time is held by the host; this is the elapsed display.
    pub recording_started_ms: Option<i64>,
    /// The recorder's list, newest state per recording.
    pub recordings: Vec<aiden_devices::shared::DeviceRecordingInfo>,
    /// Whether the Helper tools disclosure in Settings → Simulators is expanded. `None` follows
    /// its default: open while an update waits.
    pub helper_tools_open: Option<bool>,
    /// A permission or removal in Settings → Simulators waiting for its confirmation dialog.
    pub settings_confirm: Option<SettingsConfirm>,
    /// The open device's confirmed settings and the action in flight.
    pub controls: DeviceControls,
    /// What is typed and open in the Device tools drawer.
    pub tools: DeviceToolsUi,
    /// The frontmost app's bundle id or package name.
    pub foreground_app: Option<String>,
    /// Splits the simulator's foreground-app stream.
    pub foreground_feed: DeviceForegroundFeed,
    /// The Android foldable's posture, or an idle snapshot without one.
    pub android_fold: AndroidFoldSnapshot,
    /// The iPhone Duo's reported hinge and display, while it has one.
    pub duo_screen: Option<DuoScreen>,
    pub duo: DuoControlState,
    pub duo_hold: DuoHoldUi,
    /// Device tabs, the floating player's place and auto-show, remembered per window.
    pub workspace: DeviceWorkspaceStore,
    pub log: DeviceLogUi,
    /// Cached device stream grants (reused across reconnects).
    pub grant_cache: DeviceGrantCache,
    /// The accessibility tree's own size, `None` before the first read.
    pub ax_root: Option<(f64, f64)>,
    pub ax_status: Option<AxOverlayStatus>,
    /// How the shown frame is oriented; `None` reads it from its shape.
    pub screen_orientation: Option<DeviceOrientationValue>,
    /// The two-finger drag in progress over the screen.
    pub gesture: MultiTouchGesture,
    pub pinch: TrackpadPinch,
    /// The viewer rail menu that is open.
    pub rail_menu: Option<RailMenu>,
    pub menu_highlight: Option<usize>,
    /// The view the user prefers, which a [`FrameBlocker`] can hold back.
    pub viewer_mode: ViewerMode,
    /// The chat's area in window coordinates `[x, y, w, h]`. The floating player can be moved and
    /// resized once the host sets it.
    pub mini_player_area: Option<[f64; 4]>,
    /// The floating player's move or resize in progress.
    pub mini_player_drag: Option<MiniPlayerDrag>,
}

/// `DeviceFramePreference`: the device screen on its own, or framed in its 3D body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewerMode {
    Flat2D,
    #[default]
    Model3D,
}

/// Input over the 3D view. Points are 0..1 of the surface, and distances are the surface's points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Viewer3dInput {
    /// A drag: on the screen it touches the device, anywhere else (or with Option held) it turns it.
    Pointer { phase: rune::Phase, point: (f64, f64), orbit: bool },
    /// A two-finger swipe or mouse wheel, in DOM wheel units.
    Wheel { delta: (f64, f64), at: (f64, f64), momentum: bool },
    /// One step of a trackpad pinch, as a natural-log scale.
    Pinch { log_scale: f64, at: (f64, f64) },
    /// The fingers lifted after a swipe.
    ScrollEnd,
    /// The fingers lifted after a pinch.
    PinchEnd,
}

/// A change in Settings → Simulators that asks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsConfirm {
    Streaming,
    AgentAccess,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailMenu {
    Orientation,
    TextSize,
    Screenshot,
}

/// A text field in the Device tools drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolsField {
    Url,
    LaunchApp,
    Latitude,
    Longitude,
    PermissionApp,
    PushText,
    LogFilter,
}

/// A select in the Device tools drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolsSelect {
    TextSize,
    ColorFilter,
    LocationPreset,
    Permission,
}

#[derive(Debug, Clone)]
pub struct DeviceToolsUi {
    pub url: TextEdit,
    pub launch_app: TextEdit,
    pub latitude: TextEdit,
    pub longitude: TextEdit,
    pub permission_app: TextEdit,
    pub permission: DevicePermission,
    pub push_text: TextEdit,
    pub focused: Option<ToolsField>,
    pub open_select: Option<ToolsSelect>,
    /// The field whose action is running; it is cleared once the action succeeds.
    pub submitted: Option<ToolsField>,
}

impl Default for DeviceToolsUi {
    fn default() -> Self {
        Self {
            url: TextEdit::default(),
            launch_app: TextEdit::default(),
            latitude: TextEdit::default(),
            longitude: TextEdit::default(),
            permission_app: TextEdit::default(),
            permission: DevicePermission::Camera,
            push_text: TextEdit::default(),
            focused: None,
            open_select: None,
            submitted: None,
        }
    }
}

/// The drawer's event log or logcat section.
#[derive(Debug, Clone, Default)]
pub struct DeviceLogUi {
    pub buffer: DeviceEventLogBuffer,
    /// The running feed; `None` before the host opens one.
    pub feed: Option<DeviceEventFeed>,
    /// What was listed when the log was paused.
    pub frozen: Option<Vec<DeviceEventLogEntry>>,
    pub error: Option<String>,
    /// Android: follow only this app's processes. Pinned when turned on.
    pub only_app: Option<String>,
}

/// How an iPhone Duo is held, kept through display handoffs and stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DuoHoldUi {
    /// The last settled reading.
    pub settled_vertical: Option<bool>,
    /// How it was held when the current stand was entered.
    pub stand_vertical: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MiniPlayerDrag {
    pub start: MiniPlayerFrame,
    pub live: MiniPlayerFrame,
    /// Past the slop, so a release keeps the new place.
    pub moved: bool,
}

impl DevicesUiState {
    /// The app in front: the simulator's live feed, or what an emulator reports with its settings
    /// (serve-emu has no such feed).
    pub fn frontmost_app(&self) -> Option<String> {
        let reported = || self.controls.state().settings.as_ref().and_then(|settings| settings.foreground_app.clone());
        self.foreground_app.clone().or_else(reported)
    }

    /// Forgets what belongs to the device that was open. Call it when the shown device changes.
    pub fn reset_device(&mut self) {
        self.controls.hide();
        self.controls = DeviceControls::default();
        self.tools = DeviceToolsUi::default();
        self.log = DeviceLogUi::default();
        self.foreground_app = None;
        self.foreground_feed = DeviceForegroundFeed::default();
        self.android_fold = AndroidFoldSnapshot::default();
        self.duo_screen = None;
        self.duo = DuoControlState::default();
        self.duo_hold = DuoHoldUi::default();
        self.ax_root = None;
        self.ax_status = None;
        self.ax_hover = None;
        self.screen_orientation = None;
        self.gesture = MultiTouchGesture::default();
        self.pinch = TrackpadPinch::default();
        self.touch_dots.clear();
        self.rail_menu = None;
    }

    /// Applies a Duo screen config, keeping the last settled way the phone was held.
    pub fn set_duo_screen(&mut self, screen: Option<DuoScreen>) {
        if let Some(fold) = screen.as_ref().map(aiden_devices::client::duo_fold_state)
            && (fold.settled || self.duo_hold.settled_vertical.is_none())
        {
            self.duo_hold.settled_vertical = Some(fold.phone_vertical);
        }
        self.duo_screen = screen;
    }
}

/// Commands dispatched by the Devices UI to the host (e.g. `aiden-desktop`).
#[derive(Debug, Clone, PartialEq)]
pub enum DevicesCommand {
    Refresh,
    SetEnabled {
        enabled: bool,
    },
    SetAgentAccess {
        enabled: bool,
    },
    SetShareWithPairedHosts {
        enabled: bool,
    },
    SetMobileSharing {
        enabled: bool,
    },
    SetAutoShowFloating {
        enabled: bool,
    },
    OpenDevice {
        host_id: String,
        device_id: String,
    },
    CloseSession {
        host_id: String,
        device_id: String,
    },
    FloatSession {
        host_id: String,
        device_id: String,
    },
    DockSession {
        host_id: String,
        device_id: String,
    },
    /// The floating player's Close: hides it and keeps the simulator session open.
    HideFloating {
        host_id: String,
        device_id: String,
    },
    ViewerAction {
        host_id: String,
        device_id: String,
        action: String,
    },
    AttachScreenshot {
        host_id: String,
        device_id: String,
    },
    ToggleRecording {
        host_id: String,
        device_id: String,
    },
    ConnectSshHost {
        host_id: String,
    },
    DisconnectSshHost {
        host_id: String,
    },
    RemoveHelpers {
        host_id: Option<String>,
    },
    PruneHelpers {
        host_id: Option<String>,
    },
    UpdateTool {
        host_id: Option<String>,
        tool: String,
    },
    StartHost {
        host_id: String,
    },
    InspectTools,
    SaveSshHost {
        draft: SshDeviceHostDraft,
    },
    RemoveSshHost {
        host_id: String,
    },
    TestSshHost {
        draft: SshDeviceHostDraft,
    },
    ShutdownSession {
        host_id: String,
        device_id: String,
    },
    ForceCloseSession {
        host_id: String,
        device_id: String,
    },
    SetAxOverlay {
        host_id: String,
        device_id: String,
        enabled: bool,
    },
    ToggleLog {
        host_id: String,
        device_id: String,
    },
    ClearLog,
    PasteText {
        host_id: String,
        device_id: String,
        text: String,
    },
    CopyText {
        host_id: String,
        device_id: String,
    },
    EraseDevice {
        host_id: String,
        device_id: String,
    },
    SaveScreenshot {
        host_id: String,
        device_id: String,
        filename: String,
    },
    SetAndroidFold {
        host_id: String,
        device_id: String,
        posture: String,
    },
    /// One pointer phase over the live screen, normalized 0..1. `second` is the mirrored
    /// contact of an Option-drag multi-touch gesture.
    ViewerPointer {
        host_id: String,
        device_id: String,
        phase: String,
        x: f64,
        y: f64,
        second: Option<(f64, f64)>,
    },
    /// Scroll wheel over the live screen (normalized position and wheel deltas).
    ViewerScroll {
        host_id: String,
        device_id: String,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    /// A key press or release over the live screen (`code` is the platform key name).
    ViewerKey {
        host_id: String,
        device_id: String,
        code: String,
        phase: String,
    },
}

/// Host trait implemented by `aiden-desktop::App` and unit-test harnesses.
pub trait DevicesHost: 'static {
    fn device_state(&self) -> Option<&DeviceServiceState>;
    fn devices_ui(&self) -> &DevicesUiState;
    fn devices_ui_mut(&mut self) -> &mut DevicesUiState;
    fn devices_kit(&self) -> (Pal, Type, bool);
    fn on_device_command(&mut self, command: DevicesCommand, tx: &mut Tx);
    /// The accessibility nodes for the overlay (`AxNode` frames are normalized 0..1).
    fn device_ax_nodes(&self) -> &[aiden_devices::client::ax::AxNode] {
        &[]
    }
    /// Whether this host runs the typed device actions and feeds the drawer's live state. Until it
    /// does, the panel leaves out the controls that would do nothing.
    fn device_tools_connected(&self) -> bool {
        false
    }
    /// Runs one typed action and answers with [`finish_device_action`].
    fn on_device_action(&mut self, revision: u64, _input: DeviceActionInput, _tx: &mut Tx) {
        let error = Err("This build cannot change device settings.".to_owned());
        let _done = finish_device_action(self.devices_ui_mut(), revision, error);
    }
    /// Reads the device's settings and answers with `DeviceControls::finish_read`.
    fn on_device_settings_read(&mut self, revision: u64, _host_id: &str, _device_id: &str, _tx: &mut Tx) {
        self.devices_ui_mut().controls.finish_read(revision, Err("This build cannot read device settings.".to_owned()));
    }
    /// Sends Duo hinge commands, in order, through the input socket.
    fn on_duo_commands(&mut self, _commands: &[DuoCommand], _tx: &mut Tx) {
        self.devices_ui_mut().duo.error = Some("Device is disconnected.".to_owned());
    }
    /// Android: the logcat filter changed, so the feed has to be opened again.
    fn on_device_log_app_change(&mut self, _tx: &mut Tx) {}
    /// Reads a paired Mac's accessibility tree again; this Mac's refreshes on its own.
    fn on_device_ax_refresh(&mut self, _tx: &mut Tx) {}
    /// The floating player was moved or resized.
    fn on_mini_player_layout_change(&mut self, geometry: MiniPlayerGeometry, _tx: &mut Tx) {
        self.devices_ui_mut().workspace.set_geometry(geometry);
    }
    /// The user switched between the flat screen and the 3D view.
    fn on_viewer_mode_change(&mut self, mode: ViewerMode, _tx: &mut Tx) {
        self.devices_ui_mut().viewer_mode = mode;
    }
    /// Pointer, swipe and pinch input over the 3D view.
    fn on_viewer_3d_input(&mut self, _input: Viewer3dInput, _tx: &mut Tx) {}
    /// Reconnect: a stopped stream of the device on screen starts again.
    fn on_stream_reconnect(&mut self, _tx: &mut Tx) {}
    /// Restore 3D view: the device turns back to face the window, upright.
    fn on_viewer_3d_reset(&mut self, _tx: &mut Tx) {}
    /// Attach or Detach Magic Keyboard.
    fn on_magic_keyboard_toggle(&mut self, _tx: &mut Tx) {}
    /// Save framed screenshot…: the 3D view as it is drawn.
    fn on_save_framed_screenshot(&mut self, _tx: &mut Tx) {}
    /// The window's size, which dialogs are fitted into.
    fn devices_viewport(&self) -> (f32, f32) {
        (1200.0, 800.0)
    }
    /// Epoch milliseconds, for a recording's elapsed time.
    fn devices_now_ms(&self) -> i64 {
        aiden_core::Clock::now_ms(&aiden_core::SystemClock::default())
    }
    /// This Mac's offset from UTC, for event log times.
    fn devices_utc_offset_ms(&self) -> i64 {
        0
    }
}

/// The device the panel shows for the open chat: the picked session, or the chat's first one. `None`
/// while the picker is open or once the picked session has ended.
pub(crate) fn shown_session(state: Option<&DeviceServiceState>, ui: &DevicesUiState) -> Option<(String, String)> {
    let chat_id = ui.active_chat_id.as_deref()?;
    let tabs = ui.workspace.tabs(chat_id);
    if ui.selected_session.is_none() && tabs.picker && tabs.active.is_none() {
        return None;
    }
    let state = state?;
    let mut sessions = state.sessions.iter().filter(|session| {
        session.chat_id == chat_id
            && state.devices.iter().any(|d| d.host_id == session.host_id && d.id == session.device_id)
    });
    let session = match &ui.selected_session {
        Some((host_id, device_id)) => sessions.find(|s| &s.host_id == host_id && &s.device_id == device_id),
        None => sessions.next(),
    }?;
    Some((session.host_id.clone(), session.device_id.clone()))
}

/// Reads the shown device's settings. Call it when the panel starts showing a device.
pub fn read_device_settings<H: DevicesHost>(host: &mut H, tx: &mut Tx) {
    if let Some((host_id, device_id)) = shown_session(host.device_state(), host.devices_ui()) {
        let revision = host.devices_ui_mut().controls.show();
        host.on_device_settings_read(revision, &host_id, &device_id, tx);
    }
}

/// Starts one action on the shown device (a text field's Enter has no other way to name it).
pub(crate) fn start_shown_device_action<H: DevicesHost>(
    host: &mut H,
    action: DeviceActionKind,
    field: Option<ToolsField>,
    tx: &mut Tx,
) {
    if let Some(device) = shown_session(host.device_state(), host.devices_ui()) {
        start_device_action(host, &device, action, field, tx);
    }
}

/// Starts one action unless another is in flight or the settings are unknown.
pub(crate) fn start_device_action<H: DevicesHost>(
    host: &mut H,
    device: &(String, String),
    action: DeviceActionKind,
    field: Option<ToolsField>,
    tx: &mut Tx,
) {
    let Some(revision) = host.devices_ui_mut().controls.begin_action() else { return };
    host.devices_ui_mut().tools.submitted = field;
    let (host_id, device_id) = device.clone();
    host.on_device_action(revision, DeviceActionInput { host_id, device_id, action }, tx);
}

/// Applies an action's result. A field whose action succeeded is emptied, as its form is in React.
pub fn finish_device_action(
    ui: &mut DevicesUiState,
    revision: u64,
    result: Result<DeviceSettings, String>,
) -> DeviceActionSettled {
    let succeeded = result.is_ok();
    if let Some(field) = ui.tools.submitted.take().filter(|_| succeeded) {
        let edit = match field {
            ToolsField::Url => &mut ui.tools.url,
            ToolsField::LaunchApp => &mut ui.tools.launch_app,
            ToolsField::PushText => &mut ui.tools.push_text,
            ToolsField::Latitude | ToolsField::Longitude | ToolsField::PermissionApp | ToolsField::LogFilter => {
                return ui.controls.finish_action(revision, result);
            }
        };
        *edit = TextEdit::default();
    }
    ui.controls.finish_action(revision, result)
}

/// A push whose payload is plain alert text.
pub(crate) fn push_text(app_id: String, text: String) -> DeviceActionKind {
    DeviceActionKind::SendPush { app_id, payload: DevicePushPayload::Text(text) }
}
