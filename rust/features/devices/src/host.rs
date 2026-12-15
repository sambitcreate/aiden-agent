//! Host trait, UI state, and command enum for `aiden-feature-devices`.

use aiden_devices::shared::device_ssh_hosts::SshDeviceHostDraft;
use aiden_devices::shared::devices::DeviceServiceState;
use aiden_ui::{Pal, Type};
use rune::{TextEdit, Tx};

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
    pub test_message: Option<String>,
    pub install_confirm: Option<String>,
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
    pub frame_3d_ready: bool,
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
    /// Text typed into the tools drawer's "Paste to device" field.
    pub paste_text: TextEdit,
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
    /// The viewer screen's last laid-out rect `[x, y, w, h]`, for overlays.
    pub screen_rect: Option<[f32; 4]>,
    /// The space the viewer screen is fitted into, as last laid out.
    pub stage_rect: Option<[f32; 4]>,
    /// Element under the pointer over the screen (label, role).
    pub ax_hover: Option<(String, String)>,
    /// Active multi-touch indicators (normalized screen coordinates).
    pub touch_dots: Vec<(f64, f64)>,
    /// Recording start time is held by the host; this is the elapsed display.
    pub recording_started_ms: Option<i64>,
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
}
