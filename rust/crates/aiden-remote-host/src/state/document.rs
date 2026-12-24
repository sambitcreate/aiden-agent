//! `aiden-remote-v1.json`: the state document, its parser and its canonical writer.

use aiden_json::guards::has_exact_keys;
use aiden_json::{Object, Value};
use aiden_profile::RuntimeProfileId;
use aiden_remote_proto::Capability;
use aiden_remote_proto::tokens::{
    BOT_CAPABILITIES, HOST_CAPABILITIES, MOBILE_SIMULATOR_CAPABILITIES, OPT_IN_CAPABILITIES, PROGRESS_CAPABILITIES,
    SIMULATOR_CAPABILITIES,
};

use super::newer::unserved_capabilities;
use super::push::StoredPush;
use crate::error::{HostError, HostResult};
use crate::lan_ports::{DEVELOPMENT_LAN_PORT, PRODUCTION_LAN_PORT, is_reserved_lan_port};
use crate::util::{b64url, bounded_str, bounded_value, integer, safe_timestamp};

/// `STATE_VERSION`.
pub const STATE_VERSION: u32 = 1;
/// `MAX_DEVICES`.
pub const MAX_DEVICES: usize = 32;
/// `MAX_RETAINED_DEVICES`.
pub const MAX_RETAINED_DEVICES: usize = 128;
/// `MAX_APPROVED_ROOTS`.
pub const MAX_APPROVED_ROOTS: usize = 32;
/// `LAST_SEEN_WRITE_INTERVAL_MS`.
pub const LAST_SEEN_WRITE_INTERVAL_MS: i64 = 5 * 60_000;
/// `MAX_AIDEN_REMOTE_DISPLAY_NAME_CHARACTERS`.
pub const MAX_DISPLAY_NAME_CHARACTERS: usize = 80;
/// `FALLBACK_AIDEN_REMOTE_DISPLAY_NAME`.
pub const FALLBACK_DISPLAY_NAME: &str = "Aiden Agent";
/// `MAX_AIDEN_REMOTE_AGENT_APPS`.
pub const MAX_AGENT_APPS: usize = 16;
/// `AGENT_CLIENT_VERSION`.
pub const AGENT_CLIENT_VERSION: &str = "mcp-1";
/// `AIDEN_REMOTE_PHONE_RUN_CAPABILITIES`.
pub const PHONE_RUN_CAPABILITIES: &[Capability] = &[Capability::RunsObserve, Capability::RunsControl];

/// `AidenRemoteDeviceType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceType {
    /// `iphone`.
    Iphone,
    /// `ipad`.
    Ipad,
    /// `android`.
    Android,
    /// `mac`.
    Mac,
    /// `linux`.
    Linux,
    /// `agent` (an outside app connected over MCP).
    Agent,
}

impl DeviceType {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Iphone => "iphone",
            Self::Ipad => "ipad",
            Self::Android => "android",
            Self::Mac => "mac",
            Self::Linux => "linux",
            Self::Agent => "agent",
        }
    }

    /// Parses a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "iphone" => Self::Iphone,
            "ipad" => Self::Ipad,
            "android" => Self::Android,
            "mac" => Self::Mac,
            "linux" => Self::Linux,
            "agent" => Self::Agent,
            _ => return None,
        })
    }

    /// `isPairedDeviceType`.
    pub const fn is_paired(self) -> bool {
        !matches!(self, Self::Agent)
    }

    /// `mayHoldSimulatorCapabilities`: desktops.
    pub const fn is_desktop(self) -> bool {
        matches!(self, Self::Mac | Self::Linux)
    }

    /// `mayHoldMobileSimulatorCapabilities`: phones and tablets.
    pub const fn is_mobile(self) -> bool {
        matches!(self, Self::Iphone | Self::Ipad | Self::Android)
    }
}

/// `AidenRemoteAgentAccess`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAccess {
    /// `read`.
    Read,
    /// `supervised`.
    Supervised,
}

impl AgentAccess {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Supervised => "supervised",
        }
    }
}

/// `aidenRemoteAgentCapabilities(access)`.
pub fn agent_capabilities(access: AgentAccess) -> Vec<Capability> {
    match access {
        AgentAccess::Read => vec![Capability::ServerRead, Capability::ChatRead],
        AgentAccess::Supervised => vec![Capability::ServerRead, Capability::ChatRead, Capability::ChatWrite],
    }
}

/// `AidenRemoteConnectionMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionMode {
    /// `lan`.
    Lan,
    /// `tailscale`.
    Tailscale,
    /// `both`.
    Both,
}

impl ConnectionMode {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
            Self::Both => "both",
        }
    }

    /// Parses a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "lan" => Self::Lan,
            "tailscale" => Self::Tailscale,
            "both" => Self::Both,
            _ => return None,
        })
    }
}

/// `StoredAidenRemoteDevice`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredDevice {
    /// `device_…`.
    pub id: String,
    /// Display name (≤80 code points).
    pub name: String,
    /// Device type.
    pub device_type: DeviceType,
    /// Client version (≤40 code points).
    pub client_version: String,
    /// `sha256(credential)` base64url.
    pub lookup_digest: String,
    /// scrypt salt, base64url of 32 bytes.
    pub credential_salt: String,
    /// scrypt digest, base64url of 32 bytes.
    pub credential_digest: String,
    /// Granted capabilities in grant order.
    pub capabilities: Vec<Capability>,
    /// Capabilities a newer Aiden granted that this build doesn't serve. Kept, never authorizing.
    pub unserved_capabilities: Vec<String>,
    /// Bot vocabulary negotiated.
    pub accepts_bot_capabilities: bool,
    /// Progress vocabulary negotiated.
    pub accepts_progress_capabilities: bool,
    /// Creation time (ms).
    pub created_at: i64,
    /// Last durable contact (ms; 0 = never).
    pub last_seen_at: i64,
    /// Revocation time (ms).
    pub revoked_at: Option<i64>,
    /// Where its push alerts go, while it asked for them.
    pub push: Option<StoredPush>,
}

/// `AidenTailscaleOwnership`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleOwnership {
    /// Always `/api/aiden/v1`.
    pub path: String,
    /// Serve target.
    pub target: String,
}

/// `AidenMcpServerSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct McpServerSettings {
    /// Switch.
    pub enabled: bool,
    /// Committed port.
    pub port: Option<u32>,
}

/// `AidenRemoteApprovedRoot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedRoot {
    /// Root id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Absolute folder path.
    pub folder_path: String,
    /// `st_dev` as text.
    pub device: String,
    /// `st_ino` as text.
    pub inode: String,
    /// Policy revision.
    pub policy_revision: String,
    /// Creation time.
    pub created_at: i64,
    /// Granted only to Bots.
    pub bots_only: bool,
    /// The Bot grant operation that owns the root.
    pub bot_grant_operation_id: Option<String>,
}

impl ApprovedRoot {
    /// The root as TS writes an object literal of this shape.
    pub fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("id", self.id.as_str().into());
        object.insert("label", self.label.as_str().into());
        object.insert("folderPath", self.folder_path.as_str().into());
        object.insert("device", self.device.as_str().into());
        object.insert("inode", self.inode.as_str().into());
        object.insert("policyRevision", self.policy_revision.as_str().into());
        object.insert("createdAt", self.created_at.into());
        if self.bots_only {
            object.insert("botsOnly", true.into());
        }
        if let Some(id) = &self.bot_grant_operation_id {
            object.insert("botGrantOperationId", id.as_str().into());
        }
        object
    }

    /// Reads a validated root object back.
    pub fn from_object(object: &Object) -> Option<Self> {
        let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            id: text("id")?,
            label: text("label")?,
            folder_path: text("folderPath")?,
            device: text("device")?,
            inode: text("inode")?,
            policy_revision: text("policyRevision")?,
            created_at: safe_timestamp(object.get("createdAt"))?,
            bots_only: object.get("botsOnly").and_then(Value::as_bool) == Some(true),
            bot_grant_operation_id: text("botGrantOperationId"),
        })
    }
}

/// `AidenRemoteStateDocument`.
#[derive(Debug, Clone, PartialEq)]
pub struct StateDocument {
    /// `instance_…`.
    pub instance_id: String,
    /// Computer label phones show.
    pub display_name: String,
    /// Remote Access switch.
    pub enabled: bool,
    /// Listen mode.
    pub connection_mode: ConnectionMode,
    /// LAN listener port.
    pub lan_port: u32,
    /// Whether the endpoint has been committed.
    pub lan_port_committed: bool,
    /// Paired devices and outside apps (retained revoked ones included).
    pub devices: Vec<StoredDevice>,
    /// Approved roots in stored key order.
    pub approved_roots: Vec<Object>,
    /// Live Tailscale Serve ownership.
    pub tailscale_ownership: Option<TailscaleOwnership>,
    /// Pending Tailscale route outcome in stored key order.
    pub tailscale_pending_outcome: Option<Object>,
    /// MCP server settings.
    pub mcp_server: Option<McpServerSettings>,
}

fn invalid() -> HostError {
    HostError::msg("Aiden Remote state is invalid.")
}

/// `normalizeAidenRemoteDisplayName` for a non-text value.
pub fn display_name_not_text() -> HostError {
    HostError::msg("Aiden Remote display name must be text.")
}

fn is_cc_or_cf(ch: char) -> bool {
    // \p{Cc}
    if ch.is_control() {
        return true;
    }
    // \p{Cf}
    matches!(
        ch as u32,
        0xAD | 0x600..=0x605
            | 0x61C
            | 0x6DD
            | 0x70F
            | 0x890..=0x891
            | 0x8E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// JS `\s` (ECMAScript WhiteSpace + LineTerminator).
fn is_js_space(ch: char) -> bool {
    matches!(
        ch,
        '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `normalizeAidenRemoteDisplayName`.
pub fn normalize_display_name(value: &str) -> HostResult<String> {
    let mut normalized = String::new();
    let mut pending_space = false;
    for ch in value.trim_matches(is_js_space).chars() {
        if is_js_space(ch) {
            pending_space = true;
            continue;
        }
        if pending_space {
            normalized.push(' ');
            pending_space = false;
        }
        normalized.push(ch);
    }
    if !bounded_str(&normalized, MAX_DISPLAY_NAME_CHARACTERS) || normalized.chars().any(is_cc_or_cf) {
        return Err(HostError::msg(format!(
            "Aiden Remote display name must be 1–{MAX_DISPLAY_NAME_CHARACTERS} visible characters."
        )));
    }
    Ok(normalized)
}

/// `normalizeAidenRemoteDisplayName` over a JSON value.
pub fn normalize_display_name_value(value: &Value) -> HostResult<String> {
    value.as_str().map_or_else(|| Err(display_name_not_text()), normalize_display_name)
}

/// `defaultAidenRemoteDisplayName`: strips a trailing `.local`.
pub fn default_display_name(computer_name: &str) -> String {
    let trimmed = computer_name.trim_matches(is_js_space);
    let lower = trimmed.to_ascii_lowercase();
    let without = if lower.ends_with(".local.") {
        &trimmed[..trimmed.len() - 7]
    } else if lower.ends_with(".local") {
        &trimmed[..trimmed.len() - 6]
    } else {
        trimmed
    };
    normalize_display_name(without).unwrap_or_else(|_| FALLBACK_DISPLAY_NAME.to_owned())
}

/// `digestString`: 43 base64url characters.
pub fn is_digest_string(value: &str) -> bool {
    value.len() == 43 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `isBotCapability`.
pub fn is_bot(capability: Capability) -> bool {
    BOT_CAPABILITIES.contains(&capability)
}
/// `isProgressCapability`.
pub fn is_progress(capability: Capability) -> bool {
    PROGRESS_CAPABILITIES.contains(&capability)
}
/// `isSimulatorCapability`.
pub fn is_simulator(capability: Capability) -> bool {
    SIMULATOR_CAPABILITIES.contains(&capability)
}
/// `isHostCapability`.
pub fn is_host(capability: Capability) -> bool {
    HOST_CAPABILITIES.contains(&capability)
}
/// `isPhoneRunCapability`.
pub fn is_phone_run(capability: Capability) -> bool {
    PHONE_RUN_CAPABILITIES.contains(&capability)
}
/// `isMobileSimulatorCapability`.
pub fn is_mobile_simulator(capability: Capability) -> bool {
    MOBILE_SIMULATOR_CAPABILITIES.contains(&capability)
}
/// `isOptInCapability`.
pub fn is_opt_in(capability: Capability) -> bool {
    OPT_IN_CAPABILITIES.contains(&capability)
}

/// `mayHoldHostCapability`.
pub fn may_hold_host_capability(device_type: Option<DeviceType>, capability: Capability) -> bool {
    device_type.is_some_and(DeviceType::is_desktop) || is_phone_run(capability)
}

/// `parseCapabilities` over already-typed capabilities.
pub fn parse_capability_list(values: &[Capability]) -> Option<Vec<Capability>> {
    if values.len() > Capability::ALL.len() {
        return None;
    }
    let mut parsed: Vec<Capability> = Vec::with_capacity(values.len());
    for capability in values {
        if parsed.contains(capability) {
            return None;
        }
        parsed.push(*capability);
    }
    if parsed.contains(&Capability::BotWrite) && !parsed.contains(&Capability::BotRead) {
        return None;
    }
    Some(parsed)
}

/// `parseCapabilities` over raw JSON entries (unknown or non-string entries fail).
fn parse_capability_values(values: &[&Value]) -> Option<Vec<Capability>> {
    if values.len() > Capability::ALL.len() {
        return None;
    }
    let mut typed = Vec::with_capacity(values.len());
    for value in values {
        typed.push(Capability::parse(value.as_str()?)?);
    }
    parse_capability_list(&typed)
}

/// `parsePersistedCapabilities`: the ones this build serves. [`unserved_capabilities`] checks and keeps the
/// rest.
pub fn parse_persisted_capabilities(
    value: Option<&Value>,
    accepts_bot: bool,
    accepts_progress: bool,
    device_type: Option<DeviceType>,
) -> Option<Vec<Capability>> {
    let entries = value?.as_array()?;
    let known = |entry: &Value| entry.as_str().and_then(Capability::parse);
    if device_type == Some(DeviceType::Agent) {
        let ceiling = agent_capabilities(AgentAccess::Supervised);
        let kept: Vec<&Value> =
            entries.iter().filter(|entry| known(entry).is_some_and(|c| ceiling.contains(&c))).collect();
        return parse_capability_values(&kept);
    }
    let desktop = device_type.is_some_and(DeviceType::is_desktop);
    let mobile = device_type.is_some_and(DeviceType::is_mobile);
    let kept: Vec<&Value> = entries
        .iter()
        .filter(|entry| {
            known(entry).is_some_and(|c| {
                (accepts_bot || !is_bot(c))
                    && (accepts_progress || !is_progress(c))
                    && (desktop || !is_simulator(c))
                    && (!is_mobile_simulator(c) || mobile)
                    && (!is_host(c) || may_hold_host_capability(device_type, c))
            })
        })
        .collect();
    parse_capability_values(&kept)
}

/// [`parse_persisted_capabilities`] over typed capabilities.
pub fn filter_persisted_capabilities(
    capabilities: &[Capability],
    accepts_bot: bool,
    accepts_progress: bool,
    device_type: DeviceType,
) -> Option<Vec<Capability>> {
    let values = Value::Array(capabilities.iter().map(|c| Value::from(c.as_str())).collect());
    parse_persisted_capabilities(Some(&values), accepts_bot, accepts_progress, Some(device_type))
}

fn digest_value(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|text| is_digest_string(text)).map(str::to_owned)
}

fn parse_device(value: &Value) -> Option<StoredDevice> {
    let record = value.as_object()?;
    if !has_exact_keys(
        record,
        [
            "id",
            "name",
            "type",
            "clientVersion",
            "lookupDigest",
            "credentialSalt",
            "credentialDigest",
            "capabilities",
            "createdAt",
            "lastSeenAt",
        ],
        ["acceptsBotCapabilities", "acceptsProgressCapabilities", "revokedAt", "push"],
    ) {
        return None;
    }
    let accepts_bot = record.get("acceptsBotCapabilities").and_then(Value::as_bool) == Some(true);
    let accepts_progress = record.get("acceptsProgressCapabilities").and_then(Value::as_bool) == Some(true);
    let device_type = record.get("type").and_then(Value::as_str).and_then(DeviceType::parse);
    let capabilities =
        parse_persisted_capabilities(record.get("capabilities"), accepts_bot, accepts_progress, device_type);
    let optional_bool = |key: &str| record.get(key).is_none_or(|v| v.as_bool().is_some());
    if !bounded_value(record.get("id"), 128)
        || !bounded_value(record.get("name"), 80)
        || !bounded_value(record.get("clientVersion"), 40)
        || !optional_bool("acceptsBotCapabilities")
        || !optional_bool("acceptsProgressCapabilities")
    {
        return None;
    }
    let device_type = device_type?;
    let revoked_at = match record.get("revokedAt") {
        None => None,
        Some(value) => Some(safe_timestamp(Some(value))?),
    };
    let push = match record.get("push") {
        None => None,
        Some(value) => Some(StoredPush::parse(value)?),
    };
    // An outside app's grant is a fixed ceiling: nothing beyond it is kept.
    let unserved_capabilities = if device_type == DeviceType::Agent {
        Vec::new()
    } else {
        unserved_capabilities(record.get("capabilities")?.as_array()?)?
    };
    let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(StoredDevice {
        id: text("id")?,
        name: text("name")?,
        device_type,
        client_version: text("clientVersion")?,
        lookup_digest: digest_value(record.get("lookupDigest"))?,
        credential_salt: digest_value(record.get("credentialSalt"))?,
        credential_digest: digest_value(record.get("credentialDigest"))?,
        capabilities: capabilities?,
        unserved_capabilities,
        accepts_bot_capabilities: device_type != DeviceType::Agent && accepts_bot,
        accepts_progress_capabilities: device_type != DeviceType::Agent && accepts_progress,
        created_at: safe_timestamp(record.get("createdAt"))?,
        last_seen_at: safe_timestamp(record.get("lastSeenAt"))?,
        revoked_at,
        push,
    })
}

/// `parseApprovedRoot`.
pub fn parse_approved_root(value: &Value) -> Option<Object> {
    let record = value.as_object()?;
    if !has_exact_keys(
        record,
        ["id", "label", "folderPath", "device", "inode", "policyRevision", "createdAt"],
        ["botsOnly", "botGrantOperationId"],
    ) || !bounded_value(record.get("id"), 128)
        || !bounded_value(record.get("label"), 160)
        || !bounded_value(record.get("folderPath"), 4_096)
        || !bounded_value(record.get("device"), 64)
        || !bounded_value(record.get("inode"), 64)
        || !bounded_value(record.get("policyRevision"), 128)
        || safe_timestamp(record.get("createdAt")).is_none()
    {
        return None;
    }
    let bots_only = record.get("botsOnly");
    if bots_only.is_some_and(|v| v.as_bool() != Some(true)) {
        return None;
    }
    if record.contains_key("botGrantOperationId")
        && (!bounded_value(record.get("botGrantOperationId"), 256) || bots_only.is_none())
    {
        return None;
    }
    Some(record.clone())
}

fn parse_ownership(value: Option<&Value>) -> HostResult<Option<TailscaleOwnership>> {
    let Some(value) = value else { return Ok(None) };
    let error = || HostError::msg("Aiden Remote state has an invalid Tailscale ownership record.");
    let record = value.as_object().ok_or_else(error)?;
    if !has_exact_keys(record, ["path", "target"], [])
        || record.get("path").and_then(Value::as_str) != Some("/api/aiden/v1")
        || !bounded_value(record.get("target"), 2_048)
    {
        return Err(error());
    }
    Ok(Some(TailscaleOwnership {
        path: "/api/aiden/v1".to_owned(),
        target: record.get("target").and_then(Value::as_str).unwrap_or_default().to_owned(),
    }))
}

fn is_hex64(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// `parsePendingOutcome`.
pub fn parse_pending_outcome(value: Option<&Value>) -> HostResult<Option<Object>> {
    let Some(value) = value else { return Ok(None) };
    let error = || HostError::msg("Aiden Remote state has an invalid pending Tailscale outcome.");
    let record = value.as_object().ok_or_else(error)?;
    let operation_ok =
        matches!(record.get("operation").and_then(Value::as_str), Some("connect" | "takeover" | "disconnect"));
    if !has_exact_keys(
        record,
        [
            "operation",
            "target",
            "beforeFingerprint",
            "preservedFingerprint",
            "normalizeListenerScaffolding",
            "createdAt",
        ],
        ["previousTarget"],
    ) || !operation_ok
        || !bounded_value(record.get("target"), 2_048)
        || record.get("previousTarget").is_some_and(|v| !bounded_value(Some(v), 2_048))
        || !is_hex64(record.get("beforeFingerprint"))
        || !is_hex64(record.get("preservedFingerprint"))
        || record.get("normalizeListenerScaffolding").and_then(Value::as_bool).is_none()
        || safe_timestamp(record.get("createdAt")).is_none()
    {
        return Err(error());
    }
    Ok(Some(record.clone()))
}

/// `isValidMcpServerPort`.
pub fn is_valid_mcp_server_port(port: i64) -> bool {
    (1_024..=65_535).contains(&port)
}

fn parse_mcp_server(value: Option<&Value>) -> HostResult<Option<McpServerSettings>> {
    let Some(value) = value else { return Ok(None) };
    let error = || HostError::msg("Aiden Remote state contains invalid MCP server settings.");
    let record = value.as_object().ok_or_else(error)?;
    let enabled = record.get("enabled").and_then(Value::as_bool);
    let port = match record.get("port") {
        None => None,
        Some(port) => Some(integer(Some(port)).filter(|p| is_valid_mcp_server_port(*p)).ok_or_else(error)?),
    };
    if !has_exact_keys(record, ["enabled"], ["port"]) {
        return Err(error());
    }
    let enabled = enabled.ok_or_else(error)?;
    Ok(Some(McpServerSettings { enabled, port: port.and_then(|p| u32::try_from(p).ok()) }))
}

/// `createDefaultAidenRemoteState(random, displayName, lanPort)`.
pub fn create_default_state(
    random: &mut dyn FnMut(usize) -> Vec<u8>,
    display_name: Option<&str>,
    lan_port: Option<u32>,
) -> HostResult<StateDocument> {
    let lan_port = lan_port.unwrap_or(PRODUCTION_LAN_PORT);
    if !(1..65_535).contains(&lan_port) || !lan_port.is_multiple_of(2) {
        return Err(HostError::msg("Invalid default Aiden Remote listener port."));
    }
    Ok(StateDocument {
        instance_id: format!("instance_{}", b64url(&random(24))),
        display_name: normalize_display_name(display_name.unwrap_or(FALLBACK_DISPLAY_NAME))?,
        enabled: false,
        connection_mode: ConnectionMode::Lan,
        lan_port,
        lan_port_committed: false,
        devices: Vec::new(),
        approved_roots: Vec::new(),
        tailscale_ownership: None,
        tailscale_pending_outcome: None,
        mcp_server: None,
    })
}

/// `normalizeAidenRemoteStateForRuntimeProfile`.
pub fn normalize_for_runtime_profile(document: &StateDocument, profile: RuntimeProfileId) -> StateDocument {
    let mut migrated = document.clone();
    if profile == RuntimeProfileId::Development
        && is_reserved_lan_port(i64::from(document.lan_port), RuntimeProfileId::Production)
        && document.tailscale_pending_outcome.is_none()
    {
        migrated.lan_port = DEVELOPMENT_LAN_PORT + (document.lan_port - PRODUCTION_LAN_PORT);
    }
    migrated
}

/// `parseAidenRemoteStateDocument(value, legacyDisplayName)`.
pub fn parse_state_document(value: &Value, legacy_display_name: Option<&str>) -> HostResult<StateDocument> {
    let record = value.as_object().ok_or_else(invalid)?;
    if !has_exact_keys(
        record,
        ["version", "instanceId", "enabled", "connectionMode", "lanPort", "devices", "approvedRoots"],
        ["displayName", "lanPortCommitted", "tailscaleOwnership", "tailscalePendingOutcome", "mcpServer"],
    ) || record.get("version").and_then(Value::as_f64) != Some(f64::from(STATE_VERSION))
        || !bounded_value(record.get("instanceId"), 128)
    {
        return Err(invalid());
    }
    let enabled = record.get("enabled").and_then(Value::as_bool).ok_or_else(invalid)?;
    let connection_mode =
        record.get("connectionMode").and_then(Value::as_str).and_then(ConnectionMode::parse).ok_or_else(invalid)?;
    let lan_port = integer(record.get("lanPort")).filter(|p| (1..=65_535).contains(p)).ok_or_else(invalid)?;
    let lan_port_committed = match record.get("lanPortCommitted") {
        None => None,
        Some(v) => Some(v.as_bool().ok_or_else(invalid)?),
    };
    let devices = record
        .get("devices")
        .and_then(Value::as_array)
        .filter(|d| d.len() <= MAX_RETAINED_DEVICES)
        .ok_or_else(invalid)?;
    let roots = record
        .get("approvedRoots")
        .and_then(Value::as_array)
        .filter(|r| r.len() <= MAX_APPROVED_ROOTS)
        .ok_or_else(invalid)?;
    let devices: Vec<Option<StoredDevice>> = devices.iter().map(parse_device).collect();
    let roots: Vec<Option<Object>> = roots.iter().map(parse_approved_root).collect();
    let devices: Vec<StoredDevice> = devices
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| HostError::msg("Aiden Remote state contains an invalid device."))?;
    let roots: Vec<Object> = roots
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| HostError::msg("Aiden Remote state contains an invalid approved root."))?;
    let mut ids = std::collections::HashSet::new();
    let mut lookups = std::collections::HashSet::new();
    for device in &devices {
        if !ids.insert(device.id.as_str()) || !lookups.insert(device.lookup_digest.as_str()) {
            return Err(HostError::msg("Aiden Remote state contains duplicate device identity."));
        }
    }
    let mut root_ids = std::collections::HashSet::new();
    for root in &roots {
        if !root_ids.insert(root.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()) {
            return Err(HostError::msg("Aiden Remote state contains duplicate approved-root identity."));
        }
    }
    let tailscale_ownership = parse_ownership(record.get("tailscaleOwnership"))?;
    let tailscale_pending_outcome = parse_pending_outcome(record.get("tailscalePendingOutcome"))?;
    let mcp_server = parse_mcp_server(record.get("mcpServer"))?;
    let display_name = match record.get("displayName") {
        None => default_display_name(legacy_display_name.unwrap_or(FALLBACK_DISPLAY_NAME)),
        Some(name) => normalize_display_name_value(name)?,
    };
    let lan_port_committed =
        lan_port_committed.unwrap_or(enabled || !devices.is_empty() || tailscale_ownership.is_some());
    Ok(StateDocument {
        instance_id: record.get("instanceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
        display_name,
        enabled,
        connection_mode,
        lan_port: u32::try_from(lan_port).map_err(|_| invalid())?,
        lan_port_committed,
        devices,
        approved_roots: roots,
        tailscale_ownership,
        tailscale_pending_outcome,
        mcp_server,
    })
}

impl StoredDevice {
    /// The device as `JSON.stringify` writes it.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("id", self.id.as_str().into());
        object.insert("name", self.name.as_str().into());
        object.insert("type", self.device_type.as_str().into());
        object.insert("clientVersion", self.client_version.as_str().into());
        object.insert("lookupDigest", self.lookup_digest.as_str().into());
        object.insert("credentialSalt", self.credential_salt.as_str().into());
        object.insert("credentialDigest", self.credential_digest.as_str().into());
        let served = self.capabilities.iter().map(|c| c.as_str());
        let capabilities = served.chain(self.unserved_capabilities.iter().map(String::as_str));
        object.insert("capabilities", Value::Array(capabilities.map(Value::from).collect()));
        object.insert("acceptsBotCapabilities", self.accepts_bot_capabilities.into());
        object.insert("acceptsProgressCapabilities", self.accepts_progress_capabilities.into());
        object.insert("createdAt", self.created_at.into());
        object.insert("lastSeenAt", self.last_seen_at.into());
        if let Some(revoked) = self.revoked_at {
            object.insert("revokedAt", revoked.into());
        }
        if let Some(push) = &self.push {
            object.insert("push", push.to_value());
        }
        Value::Object(object)
    }
}

impl StateDocument {
    /// The document as `JSON.stringify` writes it (parse order).
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("version", STATE_VERSION.into());
        object.insert("instanceId", self.instance_id.as_str().into());
        object.insert("displayName", self.display_name.as_str().into());
        object.insert("enabled", self.enabled.into());
        object.insert("connectionMode", self.connection_mode.as_str().into());
        object.insert("lanPort", self.lan_port.into());
        object.insert("lanPortCommitted", self.lan_port_committed.into());
        object.insert("devices", Value::Array(self.devices.iter().map(StoredDevice::to_value).collect()));
        object.insert("approvedRoots", Value::Array(self.approved_roots.iter().cloned().map(Value::Object).collect()));
        if let Some(ownership) = &self.tailscale_ownership {
            let mut o = Object::new();
            o.insert("path", ownership.path.as_str().into());
            o.insert("target", ownership.target.as_str().into());
            object.insert("tailscaleOwnership", Value::Object(o));
        }
        if let Some(outcome) = &self.tailscale_pending_outcome {
            object.insert("tailscalePendingOutcome", Value::Object(outcome.clone()));
        }
        if let Some(mcp) = &self.mcp_server {
            let mut o = Object::new();
            o.insert("enabled", mcp.enabled.into());
            if let Some(port) = mcp.port {
                o.insert("port", port.into());
            }
            object.insert("mcpServer", Value::Object(o));
        }
        Value::Object(object)
    }

    /// `parseAidenRemoteStateDocument(draft)` after a mutation.
    pub fn validated(&self) -> HostResult<Self> {
        parse_state_document(&self.to_value(), None)
    }
}
