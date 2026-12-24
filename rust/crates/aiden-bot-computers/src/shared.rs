//! Renderer-safe Bot-computer status, settings, viewer grants, and formatting helpers
//! (`renderer/shared/bot-computers.ts`).

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;

/// The host id the Computer tab's device stream uses; main's viewer proxy serves nothing else.
pub const BOT_COMPUTER_VIEWER_HOST_ID: &str = "bot-computers";

/// Aiden's scroll packet tag on the viewer's input socket (`{ x, y, dx, dy }`).
pub const BOT_COMPUTER_VIEWER_SCROLL_TAG: u8 = 0x20;

/// Broadcast channel for status updates.
pub const BOT_COMPUTERS_CHANGED_CHANNEL: &str = "botComputers:changed";

/// Allowed values for `maxRunning`.
pub const BOT_COMPUTER_MAX_RUNNING_CHOICES: &[u8] = &[1, 2];

/// Allowed values for `idleStopMinutes`.
pub const BOT_COMPUTER_IDLE_STOP_CHOICES: &[u32] = &[5, 10, 15, 30, 60];

/// Every Bot-computer IPC channel name (`BOT_COMPUTER_CHANNELS`).
pub mod channels {
    pub const STATUS: &str = "botComputers:status";
    pub const SET_UP: &str = "botComputers:setUp";
    pub const CANCEL_SET_UP: &str = "botComputers:cancelSetUp";
    pub const UPDATE_BASE: &str = "botComputers:updateBase";
    pub const REMOVE_EVERYTHING: &str = "botComputers:removeEverything";
    pub const UPDATE_SETTINGS: &str = "botComputers:updateSettings";
    pub const GIVE: &str = "botComputers:give";
    pub const RESET: &str = "botComputers:reset";
    pub const REMOVE: &str = "botComputers:remove";
    pub const STOP: &str = "botComputers:stop";
    pub const VIEWER_GRANT: &str = "botComputers:viewerGrant";
    pub const TAKE_OVER: &str = "botComputers:takeOver";
    pub const GIVE_BACK: &str = "botComputers:giveBack";
    pub const POINTER: &str = "botComputers:pointer";
    pub const SET_UP_ELEMENT_CONTROL: &str = "botComputers:setUpElementControl";
    pub const CHECK_PERMISSIONS: &str = "botComputers:checkPermissions";
    pub const SKIP_PERMISSIONS: &str = "botComputers:skipPermissions";
    pub const BASE_VIEWER_GRANT: &str = "botComputers:baseViewerGrant";
}

/// Guest permissions reported while building the base (`BotComputerGuestPermissions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerGuestPermissions {
    pub accessibility: bool,
    pub screen_recording: bool,
}

/// Base build step (`BotComputerBuildStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerBuildStep {
    Create,
    Provision,
    GuestDriver,
    Permissions,
}

/// Unsupported platform reason (`reason` field of `BotComputerSetupState::Unsupported`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerUnsupportedReason {
    Platform,
    HostOs,
    /// A newer Aiden moved Bot computers to Linux; this version can't run those yet.
    LinuxComputers,
    /// No base computer, and this version may not build one: it can only build the macOS kind that
    /// Aiden has since replaced with Linux.
    SetUpOff,
}

/// Shown wherever this version would otherwise touch Linux Bot computers.
pub const BOT_COMPUTER_LINUX_UNSUPPORTED: &str = "A newer version of Aiden moved Bot computers to Linux. This version can't run them yet, so it leaves them as they are.";

/// Shown wherever Set up or Update base would otherwise be offered.
pub const BOT_COMPUTER_SET_UP_OFF: &str =
    "Bot computers are moving to Linux. This version of Aiden can't set them up yet, so it downloads nothing.";

/// Setup state machine (`BotComputerSetupState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotComputerSetupState {
    Unsupported {
        reason: BotComputerUnsupportedReason,
    },
    NotSetUp,
    #[serde(rename_all = "camelCase")]
    Downloading {
        received_bytes: u64,
        total_bytes: u64,
    },
    Verifying,
    BuildingBase {
        step: BotComputerBuildStep,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permissions: Option<BotComputerGuestPermissions>,
    },
    #[serde(rename_all = "camelCase")]
    Ready {
        base_version: String,
        base_build: String,
        update_available: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        element_control: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        element_control_note: Option<String>,
    },
    Failed {
        message: String,
        resumable: bool,
    },
}

/// Run state of a single Bot's computer (`BotComputerRunState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerRunState {
    Stopped,
    Starting,
    Running,
    Stopping,
    WaitingForSlot,
    Stale,
}

/// Who currently controls a Bot's computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerController {
    Bot,
    Person,
}

/// Status of one Bot's computer (`BotComputerStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerStatus {
    pub bot_id: String,
    pub vm_name: String,
    pub state: BotComputerRunState,
    pub base_build: String,
    pub outdated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<u64>,
    pub controller: BotComputerController,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
}

/// User-configurable Bot computers settings (`BotComputersSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersSettings {
    pub max_running: u8,
    pub idle_stop_minutes: u32,
}

impl Default for BotComputersSettings {
    fn default() -> Self {
        Self { max_running: 2, idle_stop_minutes: 10 }
    }
}

/// Partial update to [`BotComputersSettings`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_running: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_stop_minutes: Option<u32>,
}

/// Up-front disk/memory requirements (`BotComputersRequirements`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersRequirements {
    pub download_bytes: u64,
    pub base_disk_bytes: u64,
    pub setup_free_bytes: u64,
    pub memory_per_computer_bytes: u64,
    pub base_version: String,
}

/// Aggregate Bot computers status (`BotComputersStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersStatus {
    pub setup: BotComputerSetupState,
    pub settings: BotComputersSettings,
    pub disk_used_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_disk_bytes: Option<u64>,
    pub computers: Vec<BotComputerStatus>,
    pub requirements: BotComputersRequirements,
    /// This version builds no base computer, so nothing may promise that Set up can bring one back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub set_up_off: bool,
}

/// Live loopback device stream grant (`DeviceStreamGrant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStreamGrant {
    pub origin: String,
    pub token: String,
    pub expires_at: u64,
}

/// Viewer grant for a running Bot computer (`BotComputerViewerGrant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerViewerGrant {
    pub host_id: String,
    pub device_id: String,
    pub grant: DeviceStreamGrant,
}

/// Viewer grant request options (`{ start: boolean }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotComputerViewerRequest {
    pub start: bool,
}

/// Bot's last action point in framebuffer pixels (`BotComputerPointer`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BotComputerPointer {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

static DEVICE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,128}$").expect("device id regex"));
static TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{32,128}$").expect("token regex"));

/// Format bytes in decimal units (`formatHarnessBytes`).
pub fn format_harness_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", b / 1_000_000_000.0)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", b / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.1} KB", b / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

/// Format bytes as `"20 GB"` or `"8.6 GB"` (`formatBotComputerBytes`).
pub fn format_bot_computer_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 && bytes % 1_000_000_000 < 50_000_000 {
        return format!("{} GB", ((bytes as f64) / 1_000_000_000.0).round() as u64);
    }
    format_harness_bytes(bytes)
}

/// Approximate byte count (`approximateBotComputerBytes`).
pub fn approximate_bot_computer_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        return format!("about {} GB", ((bytes as f64) / 1_000_000_000.0).round() as u64);
    }
    format!("about {}", format_harness_bytes(bytes))
}

/// Validate a settings patch (`parseBotComputersSettingsPatch`).
pub fn parse_bot_computers_settings_patch(value: &Value) -> Result<BotComputersSettingsPatch, String> {
    let Some(obj) = value.as_object() else {
        return Err("Bot computer settings must be an object.".to_owned());
    };
    let mut patch = BotComputersSettingsPatch::default();
    for (key, entry) in obj {
        match key.as_str() {
            "maxRunning" => {
                let n = entry.as_u64().filter(|&v| v == 1 || v == 2);
                let Some(n) = n else {
                    return Err("At most one or two Bot computers can run at once.".to_owned());
                };
                patch.max_running = Some(n as u8);
            }
            "idleStopMinutes" => {
                let n = entry.as_u64().and_then(|v| u32::try_from(v).ok());
                let Some(n) = n.filter(|v| BOT_COMPUTER_IDLE_STOP_CHOICES.contains(v)) else {
                    return Err("Choose one of the offered idle stop times.".to_owned());
                };
                patch.idle_stop_minutes = Some(n);
            }
            other => return Err(format!("Unknown Bot computer setting: {other}")),
        }
    }
    Ok(patch)
}

/// Parse a loopback device stream grant (`parseDeviceStreamGrant`).
pub fn parse_device_stream_grant(value: &Value, now_ms: u64) -> Option<DeviceStreamGrant> {
    let obj = value.as_object()?;
    let origin = obj.get("origin")?.as_str()?;
    let token = obj.get("token")?.as_str()?;
    let expires_at = obj.get("expiresAt")?.as_u64()?;
    if expires_at <= now_ms {
        return None;
    }
    if !TOKEN_RE.is_match(token) {
        return None;
    }
    let parsed = url::Url::parse(origin).ok()?;
    if parsed.scheme() != "http" {
        return None;
    }
    let host = parsed.host_str()?;
    if host != "127.0.0.1" && host != "::1" && host != "[::1]" && host != "localhost" {
        return None;
    }
    parsed.port()?;
    if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
        return None;
    }
    Some(DeviceStreamGrant { origin: origin.to_owned(), token: token.to_owned(), expires_at })
}

/// Parse a viewer grant (`parseBotComputerViewerGrant`).
pub fn parse_bot_computer_viewer_grant(value: &Value, now_ms: u64) -> Option<BotComputerViewerGrant> {
    let obj = value.as_object()?;
    if obj.get("hostId")?.as_str()? != BOT_COMPUTER_VIEWER_HOST_ID {
        return None;
    }
    let device_id = obj.get("deviceId")?.as_str()?;
    if !DEVICE_ID_RE.is_match(device_id) {
        return None;
    }
    let grant = parse_device_stream_grant(obj.get("grant")?, now_ms)?;
    Some(BotComputerViewerGrant {
        host_id: BOT_COMPUTER_VIEWER_HOST_ID.to_owned(),
        device_id: device_id.to_owned(),
        grant,
    })
}

/// Parse viewer request options (`parseBotComputerViewerRequest`).
pub fn parse_bot_computer_viewer_request(value: Option<&Value>) -> Result<BotComputerViewerRequest, String> {
    let Some(value) = value else {
        return Ok(BotComputerViewerRequest { start: false });
    };
    let Some(obj) = value.as_object() else {
        return Err("The viewer request must be { start: boolean }.".to_owned());
    };
    for (k, v) in obj {
        if k != "start" || (!v.is_null() && !v.is_boolean()) {
            return Err("The viewer request must be { start: boolean }.".to_owned());
        }
    }
    if let Some(v) = obj.get("start")
        && !v.is_boolean()
    {
        return Err("The viewer request must be { start: boolean }.".to_owned());
    }
    Ok(BotComputerViewerRequest { start: obj.get("start").and_then(Value::as_bool) == Some(true) })
}

/// Parse a pointer inside its screen (`parseBotComputerPointer`).
pub fn parse_bot_computer_pointer(value: &Value) -> Option<BotComputerPointer> {
    let obj = value.as_object()?;
    let x = obj.get("x")?.as_f64()?;
    let y = obj.get("y")?.as_f64()?;
    let width = obj.get("width")?.as_f64()?;
    let height = obj.get("height")?.as_f64()?;
    if ![x, y, width, height].iter().all(|v| v.is_finite()) {
        return None;
    }
    if width <= 0.0 || height <= 0.0 || width > 8192.0 || height > 8192.0 {
        return None;
    }
    if x < 0.0 || y < 0.0 || x > width || y > height {
        return None;
    }
    Some(BotComputerPointer { x, y, width, height })
}

/// One-line setup summary (`botComputerSetupSummary`).
pub fn bot_computer_setup_summary(setup: &BotComputerSetupState) -> String {
    match setup {
        BotComputerSetupState::Unsupported { reason } => match reason {
            BotComputerUnsupportedReason::HostOs => "Bot computers need macOS 26 or later on this Mac.".to_owned(),
            BotComputerUnsupportedReason::Platform => "Bot computers need a Mac with Apple silicon.".to_owned(),
            BotComputerUnsupportedReason::LinuxComputers => BOT_COMPUTER_LINUX_UNSUPPORTED.to_owned(),
            BotComputerUnsupportedReason::SetUpOff => BOT_COMPUTER_SET_UP_OFF.to_owned(),
        },
        BotComputerSetupState::NotSetUp => "Not set up.".to_owned(),
        BotComputerSetupState::Downloading { received_bytes, total_bytes } => {
            if *total_bytes > 0 {
                format!(
                    "Downloading macOS {} of {}…",
                    format_harness_bytes(*received_bytes),
                    format_harness_bytes(*total_bytes)
                )
            } else {
                "Downloading macOS…".to_owned()
            }
        }
        BotComputerSetupState::Verifying => "Checking the download…".to_owned(),
        BotComputerSetupState::BuildingBase { step, .. } => {
            let copy = match step {
                BotComputerBuildStep::Create => "Installing macOS on the base computer",
                BotComputerBuildStep::Provision => "Preparing the base computer",
                BotComputerBuildStep::GuestDriver => "Installing Aiden's helper in the base computer",
                BotComputerBuildStep::Permissions => "Waiting for permissions in the base computer",
            };
            format!("{copy}…")
        }
        BotComputerSetupState::Ready { base_version, update_available, .. } => {
            if *update_available {
                format!("Ready. A newer base (macOS {base_version}) is available.")
            } else {
                format!("Ready (macOS {base_version}).")
            }
        }
        BotComputerSetupState::Failed { message, .. } => message.clone(),
    }
}

/// Download progress percentage (`botComputerSetupPercent`).
pub fn bot_computer_setup_percent(setup: &BotComputerSetupState) -> Option<u8> {
    match setup {
        BotComputerSetupState::Downloading { received_bytes, total_bytes } if *total_bytes > 0 => {
            let pct = ((*received_bytes as f64 / *total_bytes as f64) * 100.0).floor() as u64;
            Some(pct.min(100) as u8)
        }
        _ => None,
    }
}

/// Whether setup is currently busy (`botComputerSetupBusy`).
pub fn bot_computer_setup_busy(setup: &BotComputerSetupState) -> bool {
    matches!(
        setup,
        BotComputerSetupState::Downloading { .. }
            | BotComputerSetupState::Verifying
            | BotComputerSetupState::BuildingBase { .. }
    )
}

/// Plain-language state label (`botComputerStateLabel`).
pub fn bot_computer_state_label(state: BotComputerRunState, bot_name: &str) -> String {
    let owner = format!("{bot_name}'s computer");
    match state {
        BotComputerRunState::Stopped => format!("{owner} is off. It starts when {bot_name} needs it."),
        BotComputerRunState::Starting => format!("Starting {owner}…"),
        BotComputerRunState::Running => format!("{owner} is running."),
        BotComputerRunState::Stopping => format!("Stopping {owner}…"),
        BotComputerRunState::WaitingForSlot => "Waiting for another Bot's computer".to_owned(),
        BotComputerRunState::Stale => format!("{owner} didn't finish being made. Reset it to start again."),
    }
}
