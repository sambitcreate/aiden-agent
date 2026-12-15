//! Fail-closed simulator device types and parsers crossing the renderer <-> main boundary.
//! Port of `renderer/shared/devices.ts`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use super::device_ssh_hosts::{
    DeviceToolVersions, SshDeviceHostConfig, parse_device_tool_versions, parse_ssh_device_host_configs,
};

pub const LOCAL_DEVICE_HOST_ID: &str = "local";

pub const DEVICE_SETUP_NOTICE: &str = "Setup downloads two pinned helper tools, expo-device-hub and agent-device, from npm into Aiden's app data. \
Installing them also lets node-datachannel download its prebuilt native binary. \
Nothing is sent about your chats, and the simulators stay on this Mac.";

pub const MAX_DEVICE_PUSH_PAYLOAD_BYTES: usize = 4096;
const MAX_DEVICE_URL_LENGTH: usize = 2048;

pub static DEVICE_ID_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$").unwrap_or_else(|_| unreachable!("static regex"))
});

pub static DEVICE_HOST_ID_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._:-]{1,160}$").unwrap_or_else(|_| unreachable!("static regex")));

static TOOL_VERSION_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9A-Za-z.+-]{1,64}$").unwrap_or_else(|_| unreachable!("static regex")));

static TOOL_NAME_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9@/._-]{1,120}$").unwrap_or_else(|_| unreachable!("static regex")));

static TOKEN_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{43,}$").unwrap_or_else(|_| unreachable!("static regex")));

static LOOPBACK_ORIGIN_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^http://127\.0\.0\.1:([1-9][0-9]{0,4})$").unwrap_or_else(|_| unreachable!("static regex"))
});

static APP_ID_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_-]*(?:\.[A-Za-z0-9_-]+)+$").unwrap_or_else(|_| unreachable!("static regex"))
});

static URL_SCHEME_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([a-z][a-z0-9+.-]{0,31}):").unwrap_or_else(|_| unreachable!("static regex")));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DevicePlatform {
    Ios,
    Android,
}

impl DevicePlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Android => "android",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ios => "iOS",
            Self::Android => "Android",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ios" => Some(Self::Ios),
            "android" => Some(Self::Android),
            _ => None,
        }
    }
}

pub fn is_device_platform(value: &Value) -> bool {
    value.as_str().and_then(DevicePlatform::parse).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceHostKind {
    Local,
    Peer,
    Ssh,
}

impl DeviceHostKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "local" => Some(Self::Local),
            "peer" => Some(Self::Peer),
            "ssh" => Some(Self::Ssh),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Iphone,
    Ipad,
    Other,
}

impl DeviceKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "iphone" => Some(Self::Iphone),
            "ipad" => Some(Self::Ipad),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub host_id: String,
    pub id: String,
    pub name: String,
    pub platform: DevicePlatform,
    pub version: String,
    pub booted: bool,
    pub kind: DeviceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceHostStatus {
    Disabled,
    NeedsConsent,
    Installing,
    Starting,
    Ready,
    Stopped,
    Unavailable,
    Error,
}

impl DeviceHostStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "disabled" => Some(Self::Disabled),
            "needs-consent" => Some(Self::NeedsConsent),
            "installing" => Some(Self::Installing),
            "starting" => Some(Self::Starting),
            "ready" => Some(Self::Ready),
            "stopped" => Some(Self::Stopped),
            "unavailable" => Some(Self::Unavailable),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NeedsConsent => "needs-consent",
            Self::Installing => "installing",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Stopped => "stopped",
            Self::Unavailable => "unavailable",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceConsentKind {
    Streaming,
    AgentAccess,
    PeerSharing,
    MobileSharing,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceConsent {
    pub streaming: bool,
    pub agent_access: bool,
    pub peer_sharing: bool,
    #[serde(default)]
    pub mobile_sharing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceSessionOpenedBy {
    User,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSession {
    pub chat_id: String,
    pub host_id: String,
    pub device_id: String,
    pub opened_by: DeviceSessionOpenedBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceHostState {
    pub status: DeviceHostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePlatformAvailability {
    pub platform: DevicePlatform,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceHostInfo {
    pub id: String,
    pub kind: DeviceHostKind,
    pub name: String,
    pub status: DeviceHostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<DeviceToolVersions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_inspection_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<DevicePlatformAvailability>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolVersionSummary {
    pub hub: String,
    pub agent: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceServiceState {
    pub host_status: DeviceHostStatus,
    pub host_statuses: BTreeMap<String, DeviceHostState>,
    pub hosts: Vec<DeviceHostInfo>,
    pub consent: DeviceConsent,
    pub devices: Vec<DeviceSummary>,
    pub sessions: Vec<DeviceSession>,
    pub tool_versions: ToolVersionSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_hosts: Option<Vec<SshDeviceHostConfig>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceToolId {
    Hub,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceToolInfo {
    pub id: DeviceToolId,
    pub name: String,
    pub pinned: String,
    pub installed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceToolchainState {
    pub tools: Vec<DeviceToolInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStreamGrant {
    pub origin: String,
    pub token: String,
    pub expires_at: i64,
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|s| !s.is_empty())
}

fn is_host_id(s: &str) -> bool {
    DEVICE_HOST_ID_PATTERN.is_match(s)
}

fn parse_host_state(value: &Value) -> Option<DeviceHostState> {
    let obj = value.as_object()?;
    let status = DeviceHostStatus::parse(obj.get("status")?.as_str()?)?;
    let detail = match obj.get("detail") {
        None => None,
        Some(v) => Some(v.as_str()?.to_string()),
    };
    Some(DeviceHostState { status, detail })
}

fn parse_platform_availability(value: &Value) -> Option<DevicePlatformAvailability> {
    let obj = value.as_object()?;
    let platform = DevicePlatform::parse(obj.get("platform")?.as_str()?)?;
    let available = obj.get("available")?.as_bool()?;
    let reason = match obj.get("reason") {
        None => None,
        Some(v) => Some(v.as_str()?.to_string()),
    };
    Some(DevicePlatformAvailability { platform, available, reason })
}

fn parse_host_info(value: &Value) -> Option<DeviceHostInfo> {
    let obj = value.as_object()?;
    let state = parse_host_state(value)?;
    let id = obj.get("id")?.as_str()?;
    if !is_host_id(id) {
        return None;
    }
    let kind = DeviceHostKind::parse(obj.get("kind")?.as_str()?)?;
    let name = non_empty_str(obj.get("name"))?.to_string();
    let tools = match obj.get("tools") {
        None => None,
        Some(v) => Some(parse_device_tool_versions(v)?),
    };
    let tool_inspection_error = match obj.get("toolInspectionError") {
        None => None,
        Some(v) => Some(v.as_str()?.to_string()),
    };
    let platforms = match obj.get("platforms") {
        None => None,
        Some(v) => {
            let arr = v.as_array()?;
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                list.push(parse_platform_availability(item)?);
            }
            Some(list)
        }
    };
    Some(DeviceHostInfo {
        id: id.to_string(),
        kind,
        name,
        status: state.status,
        detail: state.detail,
        tools,
        tool_inspection_error,
        platforms,
    })
}

fn parse_device(value: &Value) -> Option<DeviceSummary> {
    let obj = value.as_object()?;
    let host_id = obj.get("hostId")?.as_str()?;
    if !is_host_id(host_id) {
        return None;
    }
    let id = non_empty_str(obj.get("id"))?.to_string();
    let name = non_empty_str(obj.get("name"))?.to_string();
    let platform = DevicePlatform::parse(obj.get("platform")?.as_str()?)?;
    let version = obj.get("version")?.as_str()?.to_string();
    let booted = obj.get("booted")?.as_bool()?;
    let kind = DeviceKind::parse(obj.get("kind")?.as_str()?)?;
    Some(DeviceSummary { host_id: host_id.to_string(), id, name, platform, version, booted, kind })
}

fn parse_session(value: &Value) -> Option<DeviceSession> {
    let obj = value.as_object()?;
    let chat_id = non_empty_str(obj.get("chatId"))?.to_string();
    let host_id = obj.get("hostId")?.as_str()?;
    if !is_host_id(host_id) {
        return None;
    }
    let device_id = non_empty_str(obj.get("deviceId"))?.to_string();
    let opened_by = match obj.get("openedBy")?.as_str()? {
        "user" => DeviceSessionOpenedBy::User,
        "agent" => DeviceSessionOpenedBy::Agent,
        _ => return None,
    };
    Some(DeviceSession { chat_id, host_id: host_id.to_string(), device_id, opened_by })
}

pub fn parse_device_service_state(value: &Value) -> Option<DeviceServiceState> {
    let obj = value.as_object()?;
    let host_status = DeviceHostStatus::parse(obj.get("hostStatus")?.as_str()?)?;
    let statuses_obj = obj.get("hostStatuses")?.as_object()?;
    let mut host_statuses = BTreeMap::new();
    for (k, v) in statuses_obj {
        host_statuses.insert(k.clone(), parse_host_state(v)?);
    }

    let consent_obj = obj.get("consent")?.as_object()?;
    let streaming = consent_obj.get("streaming")?.as_bool()?;
    let agent_access = consent_obj.get("agentAccess")?.as_bool()?;
    let peer_sharing = consent_obj.get("peerSharing")?.as_bool()?;
    let mobile_sharing = match consent_obj.get("mobileSharing") {
        None => false,
        Some(v) => v.as_bool()?,
    };

    let hosts_arr = obj.get("hosts")?.as_array()?;
    let mut hosts = Vec::with_capacity(hosts_arr.len());
    for item in hosts_arr {
        hosts.push(parse_host_info(item)?);
    }

    let devices_arr = obj.get("devices")?.as_array()?;
    let mut devices = Vec::with_capacity(devices_arr.len());
    for item in devices_arr {
        devices.push(parse_device(item)?);
    }

    let sessions_arr = obj.get("sessions")?.as_array()?;
    let mut sessions = Vec::with_capacity(sessions_arr.len());
    for item in sessions_arr {
        sessions.push(parse_session(item)?);
    }

    let tv = obj.get("toolVersions")?.as_object()?;
    let hub = non_empty_str(tv.get("hub"))?.to_string();
    let agent = non_empty_str(tv.get("agent"))?.to_string();

    let unavailable_reason = match obj.get("unavailableReason") {
        None => None,
        Some(v) => Some(v.as_str()?.to_string()),
    };

    let ssh_hosts = match obj.get("sshHosts") {
        None => None,
        Some(v) => Some(parse_ssh_device_host_configs(v)?),
    };

    Some(DeviceServiceState {
        host_status,
        host_statuses,
        hosts,
        consent: DeviceConsent { streaming, agent_access, peer_sharing, mobile_sharing },
        devices,
        sessions,
        tool_versions: ToolVersionSummary { hub, agent },
        unavailable_reason,
        ssh_hosts,
    })
}

fn parse_tool_info(value: &Value) -> Option<DeviceToolInfo> {
    let obj = value.as_object()?;
    let id = match obj.get("id")?.as_str()? {
        "hub" => DeviceToolId::Hub,
        "agent" => DeviceToolId::Agent,
        _ => return None,
    };
    let name = obj.get("name")?.as_str()?;
    if !TOOL_NAME_PATTERN.is_match(name) {
        return None;
    }
    let pinned = obj.get("pinned")?.as_str()?;
    if !TOOL_VERSION_PATTERN.is_match(pinned) {
        return None;
    }
    let installed_arr = obj.get("installed")?.as_array()?;
    if installed_arr.len() > 64 {
        return None;
    }
    let mut installed = Vec::with_capacity(installed_arr.len());
    for v in installed_arr {
        let s = v.as_str()?;
        if !TOOL_VERSION_PATTERN.is_match(s) {
            return None;
        }
        installed.push(s.to_string());
    }
    Some(DeviceToolInfo { id, name: name.to_string(), pinned: pinned.to_string(), installed })
}

pub fn parse_device_toolchain_state(value: &Value) -> Option<DeviceToolchainState> {
    let obj = value.as_object()?;
    let arr = obj.get("tools")?.as_array()?;
    let mut tools = Vec::with_capacity(arr.len());
    for item in arr {
        tools.push(parse_tool_info(item)?);
    }
    Some(DeviceToolchainState { tools })
}

/// Rejects anything that is not a live grant for a loopback proxy.
pub fn parse_device_stream_grant(value: &Value, now: i64) -> Option<DeviceStreamGrant> {
    let obj = value.as_object()?;
    let origin = obj.get("origin")?.as_str()?;
    let token = obj.get("token")?.as_str()?;
    let caps = LOOPBACK_ORIGIN_PATTERN.captures(origin)?;
    let port: u32 = caps.get(1)?.as_str().parse().ok()?;
    if port > 65_535 {
        return None;
    }
    if !TOKEN_PATTERN.is_match(token) {
        return None;
    }
    let expires_f = obj.get("expiresAt")?.as_f64()?;
    if !expires_f.is_finite() || expires_f <= (now as f64) {
        return None;
    }
    Some(DeviceStreamGrant { origin: origin.to_string(), token: token.to_string(), expires_at: expires_f as i64 })
}

// ---------------------------------------------------------------------------
// Typed Device Actions & Settings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceAppearance {
    Light,
    Dark,
}

impl DeviceAppearance {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceTextSize {
    Small,
    Default,
    Large,
    ExtraLarge,
}

impl DeviceTextSize {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "small" => Some(Self::Small),
            "default" => Some(Self::Default),
            "large" => Some(Self::Large),
            "extra-large" => Some(Self::ExtraLarge),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DevicePermission {
    Camera,
    Microphone,
    Photos,
    Contacts,
    Calendar,
    Reminders,
    Motion,
    MediaLibrary,
    Faceid,
    Location,
    Notifications,
}

impl DevicePermission {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "camera" => Some(Self::Camera),
            "microphone" => Some(Self::Microphone),
            "photos" => Some(Self::Photos),
            "contacts" => Some(Self::Contacts),
            "calendar" => Some(Self::Calendar),
            "reminders" => Some(Self::Reminders),
            "motion" => Some(Self::Motion),
            "media-library" => Some(Self::MediaLibrary),
            "faceid" => Some(Self::Faceid),
            "location" => Some(Self::Location),
            "notifications" => Some(Self::Notifications),
            _ => None,
        }
    }

    pub fn is_android_supported(self) -> bool {
        matches!(
            self,
            Self::Camera
                | Self::Microphone
                | Self::Photos
                | Self::Contacts
                | Self::Calendar
                | Self::Location
                | Self::Notifications
                | Self::Motion
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DevicePermissionDecision {
    Grant,
    Revoke,
    Reset,
}

impl DevicePermissionDecision {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "grant" => Some(Self::Grant),
            "revoke" => Some(Self::Revoke),
            "reset" => Some(Self::Reset),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceToggle {
    ReduceMotion,
    IncreaseContrast,
    ReduceTransparency,
    ShowBorders,
    VoiceOver,
    NetworkEnabled,
}

impl DeviceToggle {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "reduceMotion" => Some(Self::ReduceMotion),
            "increaseContrast" => Some(Self::IncreaseContrast),
            "reduceTransparency" => Some(Self::ReduceTransparency),
            "showBorders" => Some(Self::ShowBorders),
            "voiceOver" => Some(Self::VoiceOver),
            "networkEnabled" => Some(Self::NetworkEnabled),
            _ => None,
        }
    }

    pub fn supported_on(self, platform: DevicePlatform) -> bool {
        match platform {
            DevicePlatform::Ios => matches!(
                self,
                Self::ReduceMotion
                    | Self::IncreaseContrast
                    | Self::ReduceTransparency
                    | Self::ShowBorders
                    | Self::VoiceOver
            ),
            DevicePlatform::Android => matches!(self, Self::ReduceMotion | Self::NetworkEnabled),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceOrientationValue {
    Portrait,
    LandscapeLeft,
    PortraitUpsideDown,
    LandscapeRight,
}

impl DeviceOrientationValue {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "portrait" => Some(Self::Portrait),
            "landscape_left" => Some(Self::LandscapeLeft),
            "portrait_upside_down" => Some(Self::PortraitUpsideDown),
            "landscape_right" => Some(Self::LandscapeRight),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceLiquidGlass {
    Clear,
    Tinted,
}

impl DeviceLiquidGlass {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "clear" => Some(Self::Clear),
            "tinted" => Some(Self::Tinted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceColorFilter {
    None,
    Grayscale,
    RedGreen,
    GreenRed,
    BlueYellow,
}

impl DeviceColorFilter {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "grayscale" => Some(Self::Grayscale),
            "red-green" => Some(Self::RedGreen),
            "green-red" => Some(Self::GreenRed),
            "blue-yellow" => Some(Self::BlueYellow),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DevicePushPayload {
    Text(String),
    Object(Map<String, Value>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DeviceActionKind {
    SetAppearance {
        value: DeviceAppearance,
    },
    SetTextSize {
        value: DeviceTextSize,
    },
    SetToggle {
        setting: DeviceToggle,
        value: bool,
    },
    SetLiquidGlass {
        value: DeviceLiquidGlass,
    },
    SetColorFilter {
        value: DeviceColorFilter,
    },
    OpenUrl {
        url: String,
    },
    LaunchApp {
        #[serde(rename = "appId")]
        app_id: String,
    },
    TerminateApp {
        #[serde(rename = "appId")]
        app_id: String,
    },
    SendPush {
        #[serde(rename = "appId")]
        app_id: String,
        payload: DevicePushPayload,
    },
    SetPermission {
        permission: DevicePermission,
        decision: DevicePermissionDecision,
        #[serde(rename = "appId")]
        app_id: String,
    },
    SetLocation {
        latitude: f64,
        longitude: f64,
    },
    ClearLocation,
    SetOrientation {
        value: DeviceOrientationValue,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceActionInput {
    pub host_id: String,
    pub device_id: String,
    #[serde(flatten)]
    pub action: DeviceActionKind,
}

/// Checks whether a platform supports an action type (and optional toggle setting / permission).
pub fn device_action_supported(
    platform: DevicePlatform,
    action_type: &str,
    setting: Option<DeviceToggle>,
    permission: Option<DevicePermission>,
) -> bool {
    let supported_type = match platform {
        DevicePlatform::Ios => matches!(
            action_type,
            "setAppearance"
                | "setTextSize"
                | "setToggle"
                | "setLiquidGlass"
                | "setColorFilter"
                | "openUrl"
                | "launchApp"
                | "terminateApp"
                | "sendPush"
                | "setPermission"
                | "setLocation"
                | "clearLocation"
        ),
        DevicePlatform::Android => matches!(
            action_type,
            "setAppearance"
                | "setTextSize"
                | "setToggle"
                | "setOrientation"
                | "openUrl"
                | "launchApp"
                | "terminateApp"
                | "setPermission"
                | "setLocation"
                | "clearLocation"
        ),
    };
    if !supported_type {
        return false;
    }
    if action_type == "setToggle" {
        return setting.is_some_and(|s| s.supported_on(platform));
    }
    if action_type == "setPermission" && platform == DevicePlatform::Android {
        return permission.is_some_and(DevicePermission::is_android_supported);
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appearance: Option<DeviceAppearance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_size: Option<DeviceTextSize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reduce_motion: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub increase_contrast: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reduce_transparency: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_borders: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_over: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liquid_glass: Option<DeviceLiquidGlass>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_filter: Option<DeviceColorFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground_app: Option<String>,
}

pub fn is_app_id(value: &str) -> bool {
    value.len() <= 255 && APP_ID_PATTERN.is_match(value)
}

fn is_device_url(value: &str) -> bool {
    if value.is_empty() || value.chars().count() > MAX_DEVICE_URL_LENGTH {
        return false;
    }
    if value.chars().any(char::is_whitespace) {
        return false;
    }
    if value.chars().any(|c| (c as u32) < 32 || (c as u32) == 127) {
        return false;
    }
    let Some(caps) = URL_SCHEME_PATTERN.captures(value) else {
        return false;
    };
    let Some(scheme_match) = caps.get(1) else {
        return false;
    };
    let scheme = scheme_match.as_str().to_ascii_lowercase();
    if matches!(scheme.as_str(), "file" | "javascript" | "data" | "vbscript" | "blob") {
        return false;
    }
    if scheme == "http" || scheme == "https" {
        return Url::parse(value).ok().and_then(|u| u.host_str().map(|h| !h.is_empty())).unwrap_or(false);
    }
    true
}

fn parse_push_payload(value: &Value) -> Option<DevicePushPayload> {
    match value {
        Value::String(s) => {
            if !s.trim().is_empty() && s.len() <= MAX_DEVICE_PUSH_PAYLOAD_BYTES {
                Some(DevicePushPayload::Text(s.clone()))
            } else {
                None
            }
        }
        Value::Object(map) => {
            let encoded = serde_json::to_string(map).ok()?;
            if encoded.len() <= MAX_DEVICE_PUSH_PAYLOAD_BYTES {
                Some(DevicePushPayload::Object(map.clone()))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn in_range(value: Option<&Value>, limit: f64) -> Option<f64> {
    let v = value?.as_f64()?;
    if v.is_finite() && v.abs() <= limit { Some(v) } else { None }
}

pub fn parse_device_action_input(value: &Value) -> Option<DeviceActionInput> {
    let obj = value.as_object()?;
    let host_id = obj.get("hostId")?.as_str()?;
    let device_id = obj.get("deviceId")?.as_str()?;
    let kind_str = obj.get("type")?.as_str()?;
    if !is_host_id(host_id) || !DEVICE_ID_PATTERN.is_match(device_id) {
        return None;
    }

    let action = match kind_str {
        "setAppearance" => {
            DeviceActionKind::SetAppearance { value: DeviceAppearance::parse(obj.get("value")?.as_str()?)? }
        }
        "setTextSize" => DeviceActionKind::SetTextSize { value: DeviceTextSize::parse(obj.get("value")?.as_str()?)? },
        "setToggle" => DeviceActionKind::SetToggle {
            setting: DeviceToggle::parse(obj.get("setting")?.as_str()?)?,
            value: obj.get("value")?.as_bool()?,
        },
        "setLiquidGlass" => {
            DeviceActionKind::SetLiquidGlass { value: DeviceLiquidGlass::parse(obj.get("value")?.as_str()?)? }
        }
        "setColorFilter" => {
            DeviceActionKind::SetColorFilter { value: DeviceColorFilter::parse(obj.get("value")?.as_str()?)? }
        }
        "openUrl" => {
            let url = obj.get("url")?.as_str()?;
            if !is_device_url(url) {
                return None;
            }
            DeviceActionKind::OpenUrl { url: url.to_string() }
        }
        "launchApp" => {
            let app_id = obj.get("appId")?.as_str()?;
            if !is_app_id(app_id) {
                return None;
            }
            DeviceActionKind::LaunchApp { app_id: app_id.to_string() }
        }
        "terminateApp" => {
            let app_id = obj.get("appId")?.as_str()?;
            if !is_app_id(app_id) {
                return None;
            }
            DeviceActionKind::TerminateApp { app_id: app_id.to_string() }
        }
        "sendPush" => {
            let app_id = obj.get("appId")?.as_str()?;
            if !is_app_id(app_id) {
                return None;
            }
            let payload = parse_push_payload(obj.get("payload")?)?;
            DeviceActionKind::SendPush { app_id: app_id.to_string(), payload }
        }
        "setPermission" => {
            let permission = DevicePermission::parse(obj.get("permission")?.as_str()?)?;
            let decision = DevicePermissionDecision::parse(obj.get("decision")?.as_str()?)?;
            let app_id = obj.get("appId")?.as_str()?;
            if !is_app_id(app_id) {
                return None;
            }
            DeviceActionKind::SetPermission { permission, decision, app_id: app_id.to_string() }
        }
        "setLocation" => DeviceActionKind::SetLocation {
            latitude: in_range(obj.get("latitude"), 90.0)?,
            longitude: in_range(obj.get("longitude"), 180.0)?,
        },
        "clearLocation" => DeviceActionKind::ClearLocation,
        "setOrientation" => {
            DeviceActionKind::SetOrientation { value: DeviceOrientationValue::parse(obj.get("value")?.as_str()?)? }
        }
        _ => return None,
    };

    Some(DeviceActionInput { host_id: host_id.to_string(), device_id: device_id.to_string(), action })
}

pub fn parse_device_settings(value: &Value) -> Option<DeviceSettings> {
    let obj = value.as_object()?;
    let mut settings = DeviceSettings::default();
    if let Some(v) = obj.get("appearance") {
        settings.appearance = Some(DeviceAppearance::parse(v.as_str()?)?);
    }
    if let Some(v) = obj.get("textSize") {
        settings.text_size = Some(DeviceTextSize::parse(v.as_str()?)?);
    }
    if let Some(v) = obj.get("reduceMotion") {
        settings.reduce_motion = Some(v.as_bool()?);
    }
    if let Some(v) = obj.get("increaseContrast") {
        settings.increase_contrast = Some(v.as_bool()?);
    }
    if let Some(v) = obj.get("reduceTransparency") {
        settings.reduce_transparency = Some(v.as_bool()?);
    }
    if let Some(v) = obj.get("showBorders") {
        settings.show_borders = Some(v.as_bool()?);
    }
    if let Some(v) = obj.get("voiceOver") {
        settings.voice_over = Some(v.as_bool()?);
    }
    if let Some(v) = obj.get("networkEnabled") {
        settings.network_enabled = Some(v.as_bool()?);
    }
    if let Some(v) = obj.get("liquidGlass") {
        settings.liquid_glass = Some(DeviceLiquidGlass::parse(v.as_str()?)?);
    }
    if let Some(v) = obj.get("colorFilter") {
        settings.color_filter = Some(DeviceColorFilter::parse(v.as_str()?)?);
    }
    if let Some(v) = obj.get("foregroundApp") {
        let app = v.as_str()?;
        if !is_app_id(app) {
            return None;
        }
        settings.foreground_app = Some(app.to_string());
    }
    Some(settings)
}
