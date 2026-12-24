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

/// The id of the computer Bots share, and its name until someone renames it.
pub const BOT_COMPUTER_SHARED_ID: &str = "shared";
pub const BOT_COMPUTER_SHARED_DEFAULT_NAME: &str = "Shared computer";

/// Allowed values for `maxRunning`, up to the host's own limit.
pub const BOT_COMPUTER_MAX_RUNNING_CHOICES: &[u8] = &[1, 2, 3, 4];

/// Offered "Computers running at once" values up to the host's limit (`botComputerMaxRunningChoices`).
pub fn bot_computer_max_running_choices(limit: u8) -> &'static [u8] {
    &BOT_COMPUTER_MAX_RUNNING_CHOICES[..usize::from(limit).min(BOT_COMPUTER_MAX_RUNNING_CHOICES.len())]
}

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
    pub const DISMISS_MIGRATION_NOTICE: &str = "botComputers:dismissMigrationNotice";
    pub const ASSIGN_COMPUTER: &str = "botComputers:assignComputer";
    pub const CREATE_COMPUTER: &str = "botComputers:createComputer";
    pub const RENAME_COMPUTER: &str = "botComputers:renameComputer";
    pub const DELETE_COMPUTER: &str = "botComputers:deleteComputer";
    pub const RESET_COMPUTER: &str = "botComputers:resetComputer";
}

/// Base build step (`BotComputerBuildStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerBuildStep {
    Create,
    Provision,
    GuestDriver,
}

/// Unsupported platform reason (`reason` field of `BotComputerSetupState::Unsupported`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerUnsupportedReason {
    Platform,
    HostOs,
    /// Set up is turned off in this version of Aiden.
    SetUpOff,
}

/// Shown wherever Set up would otherwise be offered while it is turned off.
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
    },
    #[serde(rename_all = "camelCase")]
    Ready {
        base_version: String,
        base_build: String,
        update_available: bool,
        /// The base's guest driver passed its probe: Bots can act on screen elements, not only pixels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        element_control: Option<bool>,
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

/// Whether a new Bot joins the shared computer or gets its own (`BotComputerDefaultMode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerDefaultMode {
    #[default]
    Shared,
    Dedicated,
}

/// `BotComputerKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerKind {
    Shared,
    Dedicated,
}

/// Which computer to put a Bot on (`BotComputerAssignTarget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotComputerAssignTarget {
    Shared,
    #[serde(rename_all = "camelCase")]
    Existing {
        computer_id: String,
    },
    New {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

/// One Linux computer, whoever uses it (`BotComputerVmStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerVmStatus {
    pub id: String,
    pub name: String,
    pub kind: BotComputerKind,
    pub vm_name: String,
    pub state: BotComputerRunState,
    pub base_build: String,
    pub outdated: bool,
    pub assigned_bot_ids: Vec<String>,
    /// The Bot whose turn it is on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_bot_id: Option<String>,
    /// Bots waiting for their turn, in order.
    pub queued_bot_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_used_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<u64>,
    pub controller: BotComputerController,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
}

/// Status of one Bot's computer (`BotComputerStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerStatus {
    pub bot_id: String,
    pub vm_name: String,
    /// The computer this Bot is on: `"shared"`, or a dedicated one's id.
    pub computer_id: String,
    pub computer_name: String,
    /// Other Bots use it, or may.
    pub shared: bool,
    pub state: BotComputerRunState,
    pub base_build: String,
    pub outdated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<u64>,
    pub controller: BotComputerController,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// The Bot whose turn it is on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_bot_id: Option<String>,
    /// This Bot's place in the line for its turn, from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<usize>,
}

/// User-configurable Bot computers settings (`BotComputersSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersSettings {
    pub max_running: u8,
    pub idle_stop_minutes: u32,
    pub default_computer_mode: BotComputerDefaultMode,
}

impl Default for BotComputersSettings {
    fn default() -> Self {
        Self { max_running: 2, idle_stop_minutes: 10, default_computer_mode: BotComputerDefaultMode::Shared }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_computer_mode: Option<BotComputerDefaultMode>,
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
    /// The most computers this Mac's memory allows at once (1 to 4).
    pub max_running_limit: u8,
}

/// Shown once after an upgrade removed macOS Bot computers (`BotComputersMigrationNotice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersMigrationNotice {
    pub freed_bytes: u64,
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
    /// Every Linux computer, shared and dedicated.
    pub vms: Vec<BotComputerVmStatus>,
    pub computers: Vec<BotComputerStatus>,
    pub requirements: BotComputersRequirements,
    /// Present until Set up finishes, Remove everything runs, or the person dismisses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration_notice: Option<BotComputersMigrationNotice>,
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

/// Freed space in whole GB (`formatBotComputerFreedSpace`).
pub fn format_bot_computer_freed_space(bytes: u64) -> String {
    match bytes {
        0 => "0 GB".to_owned(),
        1_000_000_000.. => format!("{} GB", (bytes as f64 / 1_000_000_000.0).round() as u64),
        _ => format_bot_computer_bytes(bytes),
    }
}

/// The one-time Settings notice after macOS Bot computers were removed (`botComputersMigrationNoticeText`).
pub fn bot_computers_migration_notice_text(freed_bytes: u64) -> String {
    let freed = match freed_bytes {
        0 => String::new(),
        bytes => format!(" and freed {}", format_bot_computer_freed_space(bytes)),
    };
    format!("Bot computers now run Linux. Your Mac computers were removed{freed}. Set up to continue.")
}

/// Names JavaScript objects already answer to, which earlier files could never hold as an id.
const RESERVED_KEYS: [&str; 9] = [
    "__proto__",
    "constructor",
    "prototype",
    "tostring",
    "tolocalestring",
    "valueof",
    "hasownproperty",
    "isprototypeof",
    "propertyisenumerable",
];
static COMPUTER_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z0-9][a-z0-9_-]{0,63}\z").expect("computer id regex"));
static FORMATTING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cf}").expect("format character regex"));

pub(crate) fn safe_key(key: &str) -> bool {
    !key.is_empty() && !RESERVED_KEYS.contains(&key.to_ascii_lowercase().as_str())
}

/// A computer id as Aiden makes them (`parseBotComputerId`).
pub fn parse_bot_computer_id(value: &str) -> Result<String, String> {
    if COMPUTER_ID_RE.is_match(value) && safe_key(value) {
        Ok(value.to_owned())
    } else {
        Err("Invalid computer id.".to_owned())
    }
}

/// A name a person gave a computer (`parseBotComputerName`).
pub fn parse_bot_computer_name(value: &str) -> Result<String, String> {
    let name = value.trim();
    if !(1..=64).contains(&name.encode_utf16().count()) {
        return Err("Computer name must be 1–64 characters.".to_owned());
    }
    if FORMATTING_RE.is_match(name) {
        return Err("Computer name cannot contain formatting characters.".to_owned());
    }
    if name.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Err("Computer name cannot contain control characters.".to_owned());
    }
    Ok(name.to_owned())
}

/// The computer a Bot should go on (`parseBotComputerAssignTarget`).
pub fn parse_bot_computer_assign_target(value: &Value) -> Result<BotComputerAssignTarget, String> {
    let input = value.as_object().ok_or("Computer target must be an object.")?;
    let only = |allowed: &str| input.keys().all(|key| key == "kind" || key == allowed);
    match input.get("kind").and_then(Value::as_str) {
        Some("shared") if input.len() == 1 => Ok(BotComputerAssignTarget::Shared),
        Some("shared") => Err("Shared computer target accepts no extra fields.".to_owned()),
        Some("existing") if only("computerId") => {
            let id = input.get("computerId").and_then(Value::as_str).unwrap_or_default();
            Ok(BotComputerAssignTarget::Existing { computer_id: parse_bot_computer_id(id)? })
        }
        Some("existing") => Err("Existing computer target accepts only kind and computerId.".to_owned()),
        Some("new") if only("name") => match input.get("name") {
            None => Ok(BotComputerAssignTarget::New { name: None }),
            Some(name) => {
                let name = name.as_str().ok_or("Computer name must be a string.")?;
                Ok(BotComputerAssignTarget::New { name: Some(parse_bot_computer_name(name)?) })
            }
        },
        Some("new") => Err("New computer target accepts only kind and optional name.".to_owned()),
        _ => Err("Computer target kind must be \"shared\", \"existing\", or \"new\".".to_owned()),
    }
}

/// `{ force?: boolean }` for deleting or resetting a computer (`parseBotComputerDeleteOptions`,
/// `parseBotComputerResetOptions`). `action` is "Delete" or "Reset".
pub fn parse_bot_computer_force(action: &str, value: Option<&Value>) -> Result<bool, String> {
    let malformed = || format!("{action} computer options must be {{ force?: boolean }}.");
    let Some(value) = value else {
        return Ok(false);
    };
    let input = value.as_object().filter(|input| input.keys().all(|key| key == "force")).ok_or_else(malformed)?;
    input.get("force").map_or(Ok(false), |force| force.as_bool().ok_or_else(malformed))
}

/// Validate a settings patch (`parseBotComputersSettingsPatch`).
pub fn parse_bot_computers_settings_patch(
    value: &Value,
    max_running_limit: u8,
) -> Result<BotComputersSettingsPatch, String> {
    let Some(obj) = value.as_object() else {
        return Err("Bot computer settings must be an object.".to_owned());
    };
    let mut patch = BotComputersSettingsPatch::default();
    for (key, entry) in obj {
        match key.as_str() {
            "maxRunning" => {
                let n = entry.as_u64().and_then(|v| u8::try_from(v).ok());
                let Some(n) = n.filter(|n| (1..=max_running_limit).contains(n)) else {
                    return Err(match max_running_limit {
                        1 => "At most one Bot computer can run at once on this Mac.".to_owned(),
                        limit => format!("At most {limit} Bot computers can run at once on this Mac."),
                    });
                };
                patch.max_running = Some(n);
            }
            "idleStopMinutes" => {
                let n = entry.as_u64().and_then(|v| u32::try_from(v).ok());
                let Some(n) = n.filter(|v| BOT_COMPUTER_IDLE_STOP_CHOICES.contains(v)) else {
                    return Err("Choose one of the offered idle stop times.".to_owned());
                };
                patch.idle_stop_minutes = Some(n);
            }
            "defaultComputerMode" => {
                patch.default_computer_mode = Some(match entry.as_str() {
                    Some("shared") => BotComputerDefaultMode::Shared,
                    Some("dedicated") => BotComputerDefaultMode::Dedicated,
                    _ => return Err("Default computer mode must be \"shared\" or \"dedicated\".".to_owned()),
                });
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
            BotComputerUnsupportedReason::HostOs => "Bot computers need macOS 14 or later on this Mac.".to_owned(),
            BotComputerUnsupportedReason::Platform => "Bot computers need a Mac with Apple silicon.".to_owned(),
            BotComputerUnsupportedReason::SetUpOff => BOT_COMPUTER_SET_UP_OFF.to_owned(),
        },
        BotComputerSetupState::NotSetUp => "Not set up.".to_owned(),
        BotComputerSetupState::Downloading { received_bytes, total_bytes } => {
            if *total_bytes > 0 {
                format!(
                    "Downloading Debian Linux {} of {}…",
                    format_harness_bytes(*received_bytes),
                    format_harness_bytes(*total_bytes)
                )
            } else {
                "Downloading Debian Linux…".to_owned()
            }
        }
        BotComputerSetupState::Verifying => "Checking the download…".to_owned(),
        BotComputerSetupState::BuildingBase { step } => {
            let copy = match step {
                BotComputerBuildStep::Create => "Setting up Debian Linux on the base computer",
                BotComputerBuildStep::Provision => "Preparing the base computer",
                BotComputerBuildStep::GuestDriver => "Installing Aiden's helper in the base computer",
            };
            format!("{copy}…")
        }
        BotComputerSetupState::Ready { base_version, update_available, .. } => {
            if *update_available {
                format!("Ready. A newer base (Debian {base_version}) is available.")
            } else {
                format!("Ready (Debian {base_version}).")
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
