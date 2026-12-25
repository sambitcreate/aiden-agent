//! Renderer-safe Bot capability vocabulary: `renderer/shared/bot-capabilities.ts`.
//!
//! Also holds the small shared helpers (bounded text, canonical facts fingerprint, hashing,
//! HMAC-SHA256) used by the capability catalog, bindings, store core and checkpoint modules.

use std::collections::BTreeSet;
use std::fmt;

use aiden_shared::bots::secret_service_errors::bot_secret_service_guidance;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::capability::errors::BotCapabilityUnavailableError;

/// `BOT_CAPABILITY_STORE_VERSION`.
pub const BOT_CAPABILITY_STORE_VERSION: i64 = 3;
/// `BOT_FULL_ACCESS_NOTICE_VERSION`.
pub const BOT_FULL_ACCESS_NOTICE_VERSION: &str = "bot-full-access-v1";
/// `BOT_WEB_SEARCH_CAPABILITY_LABEL`.
pub const BOT_WEB_SEARCH_CAPABILITY_LABEL: &str = "Web search";

/// `BOT_CAPABILITY_LIMITS` plus `catalogRevisionChars`.
pub mod limits {
    pub use crate::types::capability_limits::*;

    /// `catalogRevisionChars`.
    pub const CATALOG_REVISION_CHARS: usize = 128;
}

/// `BotCapabilityValidationError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityValidationError {
    /// Error message.
    pub message: String,
}

impl BotCapabilityValidationError {
    /// Create with a message.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl fmt::Display for BotCapabilityValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BotCapabilityValidationError {}

/// Errors from capability parsing/validation helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityError {
    /// A `BotCapabilityValidationError`.
    Validation(String),
    /// A generic `Error` thrown by the TS parser.
    Message(String),
    /// A `BotCapabilityUnavailableError`.
    Unavailable(String),
    /// A `BotCapabilityBindingDriftError`, with the groups that drifted.
    Drift(crate::capability::bindings::BotCapabilityBindingDriftError),
    /// A `BotCapabilityRevisionConflictError`.
    RevisionConflict(String),
    /// A `BotCapabilityCatalogConflictError`.
    CatalogConflict(String),
    /// A `BotCapabilitySubsetError`.
    Subset,
    /// A `BotCapabilityNoticeRequiredError`.
    NoticeRequired,
    /// A `BotCapabilityCommitUncertainError`.
    CommitUncertain(String),
}

impl CapabilityError {
    /// Whether this is the unavailable class.
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }

    /// The conflicting current revision, if this is a revision or catalog conflict.
    pub fn current_revision(&self) -> Option<&str> {
        match self {
            Self::RevisionConflict(revision) | Self::CatalogConflict(revision) => Some(revision),
            _ => None,
        }
    }
}

impl fmt::Display for CapabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(m) | Self::Message(m) | Self::Unavailable(m) => f.write_str(m),
            Self::Drift(drift) => drift.fmt(f),
            Self::RevisionConflict(_) => f.write_str("Bot access changed on another surface."),
            Self::CatalogConflict(_) => {
                f.write_str("Bot capability choices changed. Review the current choices and try again.")
            }
            Self::Subset => f.write_str("This chat cannot use more access than its Bot allows."),
            Self::NoticeRequired => f.write_str("Review the current Bot access notice before this Bot acts."),
            Self::CommitUncertain(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for CapabilityError {}

impl From<BotCapabilityUnavailableError> for CapabilityError {
    /// A keyring that can't be used becomes its fixed, safe guidance here, so the way out reaches
    /// the person through every caller that only passes the text on.
    fn from(error: BotCapabilityUnavailableError) -> Self {
        Self::Unavailable(bot_secret_service_guidance(error.reason).map_or(error.message, str::to_owned))
    }
}

impl From<BotCapabilityValidationError> for CapabilityError {
    fn from(error: BotCapabilityValidationError) -> Self {
        Self::Validation(error.message)
    }
}

impl From<String> for CapabilityError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

/// Compact error alias used across the capability modules.
pub type CapResult<T> = Result<T, CapabilityError>;

/// `botCapabilityFactsFingerprint`: SHA-256 hex of canonical JSON.
pub fn bot_capability_facts_fingerprint(value: &Value) -> String {
    sha256_hex(canonical_json(value).as_bytes())
}

/// Hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_encode(&digest)
}

/// Lowercase hex encoding.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Decode lowercase/uppercase hex bytes.
pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks(2) {
        let digit = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            }
        };
        out.push((digit(pair[0])? << 4) | digit(pair[1])?);
    }
    Some(out)
}

/// `canonicalJson`: sorted-key JSON with no whitespace.
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let parts: Vec<String> = entries
                .into_iter()
                .map(|(key, child)| {
                    format!("{}:{}", serde_json::to_string(key).unwrap_or_default(), canonical_json(child))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// HMAC-SHA256 (RFC 2104) over one or more message chunks.
pub fn hmac_sha256(key: &[u8], chunks: &[&[u8]]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        block[..32].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = [0u8; 64];
    let mut outer = [0u8; 64];
    for i in 0..64 {
        inner[i] = block[i] ^ 0x36;
        outer[i] = block[i] ^ 0x5c;
    }
    let mut inner_hash = Sha256::new();
    inner_hash.update(inner);
    for chunk in chunks {
        inner_hash.update(chunk);
    }
    let inner_digest = inner_hash.finalize();
    let mut outer_hash = Sha256::new();
    outer_hash.update(outer);
    outer_hash.update(inner_digest);
    outer_hash.finalize().into()
}

/// Constant-time byte comparison.
pub fn timing_safe_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Base64url no-pad encoding.
pub fn base64url_no_pad(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `botAccessSummaries`.
pub fn bot_access_summaries(platform: Option<&str>) -> (String, String) {
    let noun = crate::rules::types::local_computer_noun(platform);
    (
        format!("Can use your {noun}, shell, enabled connections, and skills."),
        "Uses only the access you select. This chat can reduce it further.".to_owned(),
    )
}

/// `botFullComputerLabel`.
pub fn bot_full_computer_label(platform: Option<&str>) -> String {
    format!("Full {}", crate::rules::types::local_computer_noun(platform))
}

/// `botFileScopeSelectionGuidance`.
pub fn bot_file_scope_selection_guidance(platform: Option<&str>) -> String {
    format!(
        "Choose {}, Bot folder, approved locations with the Bot folder, or Files Off.",
        bot_full_computer_label(platform)
    )
}

/// `BotNoticeDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotNoticeDecision {
    /// Continue with Full access.
    #[serde(rename = "continue_full")]
    ContinueFull,
    /// Customize first.
    #[serde(rename = "customize_first")]
    CustomizeFirst,
}

impl BotNoticeDecision {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ContinueFull => "continue_full",
            Self::CustomizeFirst => "customize_first",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "continue_full" => Some(Self::ContinueFull),
            "customize_first" => Some(Self::CustomizeFirst),
            _ => None,
        }
    }
}

/// `BotFileScopeKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotFileScopeKind {
    /// Whole computer.
    #[serde(rename = "full_mac")]
    FullMac,
    /// The Bot's own folder.
    #[serde(rename = "bot_home")]
    BotHome,
    /// Approved locations with the Bot folder.
    #[serde(rename = "approved_location")]
    ApprovedLocation,
}

impl BotFileScopeKind {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullMac => "full_mac",
            Self::BotHome => "bot_home",
            Self::ApprovedLocation => "approved_location",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "full_mac" => Some(Self::FullMac),
            "bot_home" => Some(Self::BotHome),
            "approved_location" => Some(Self::ApprovedLocation),
            _ => None,
        }
    }
}

/// `BotModelSelection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotModelSelection {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
}

/// `BotCapabilityOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityOption {
    /// Opaque main-minted id.
    pub id: String,
    /// Public label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `BotFileScopeOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotFileScopeOption {
    /// Opaque id.
    pub id: String,
    /// Public label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Scope kind.
    pub kind: BotFileScopeKind,
}

/// `BotModelOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotModelOption {
    /// Opaque id.
    pub id: String,
    /// Public label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Whether the model accepts images (absent on legacy bound model options).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
}

/// `BotProviderOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderOption {
    /// Opaque id.
    pub id: String,
    /// Public label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// The models.
    pub models: Vec<BotModelOption>,
}

/// `BotNoticeStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotNoticeStatus {
    /// Requires acknowledgement.
    Pending,
    /// Acknowledged.
    Acknowledged {
        /// ISO timestamp.
        accepted_at: String,
        /// The decision.
        accepted_decision: BotNoticeDecision,
    },
}

impl BotNoticeStatus {
    /// `requiresAcknowledgement`.
    pub fn requires_acknowledgement(&self) -> bool {
        matches!(self, Self::Pending)
    }

    /// Convert to the exact JSON shape.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("version".to_owned(), Value::String(BOT_FULL_ACCESS_NOTICE_VERSION.to_owned()));
        match self {
            Self::Pending => {
                map.insert("requiresAcknowledgement".to_owned(), Value::Bool(true));
            }
            Self::Acknowledged { accepted_at, accepted_decision } => {
                map.insert("requiresAcknowledgement".to_owned(), Value::Bool(false));
                map.insert("acceptedAt".to_owned(), Value::String(accepted_at.clone()));
                map.insert("acceptedDecision".to_owned(), Value::String(accepted_decision.as_str().to_owned()));
            }
        }
        Value::Object(map)
    }

    /// Parse from a JSON value (strict).
    pub fn from_value(value: &Value) -> CapResult<Self> {
        let map = value
            .as_object()
            .ok_or_else(|| CapabilityError::Message("Bot capability notice must be plain data.".to_owned()))?;
        for key in map.keys() {
            if !matches!(key.as_str(), "version" | "requiresAcknowledgement" | "acceptedAt" | "acceptedDecision") {
                return Err(CapabilityError::Message(
                    "Bot capability notice contains an unsafe or unexpected field.".to_owned(),
                ));
            }
        }
        if map.get("version").and_then(Value::as_str) != Some(BOT_FULL_ACCESS_NOTICE_VERSION) {
            return Err(CapabilityError::Message("Bot capability notice is invalid.".to_owned()));
        }
        let requires = map
            .get("requiresAcknowledgement")
            .and_then(Value::as_bool)
            .ok_or_else(|| CapabilityError::Message("Bot capability notice is invalid.".to_owned()))?;
        if requires {
            if map.len() != 2 || map.contains_key("acceptedAt") || map.contains_key("acceptedDecision") {
                return Err(CapabilityError::Message(
                    "A pending Bot capability notice cannot contain acceptance data.".to_owned(),
                ));
            }
            return Ok(Self::Pending);
        }
        let accepted_at = map.get("acceptedAt").and_then(Value::as_str);
        let decision = map.get("acceptedDecision").and_then(Value::as_str).and_then(BotNoticeDecision::parse);
        let (Some(accepted_at), Some(decision)) = (accepted_at, decision) else {
            return Err(CapabilityError::Message("An acknowledged Bot capability notice is invalid.".to_owned()));
        };
        if map.len() != 4 || !is_valid_iso_timestamp(accepted_at) {
            return Err(CapabilityError::Message("An acknowledged Bot capability notice is invalid.".to_owned()));
        }
        Ok(Self::Acknowledged { accepted_at: accepted_at.to_owned(), accepted_decision: decision })
    }
}

fn is_valid_iso_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 20 {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| bytes.get(range).is_some_and(|b| b.iter().all(u8::is_ascii_digit));
    if !digits(0..4) || bytes[4] != b'-' || !digits(5..7) || bytes[7] != b'-' || !digits(8..10) {
        return false;
    }
    if bytes[10] != b'T'
        || !digits(11..13)
        || bytes[13] != b':'
        || !digits(14..16)
        || bytes[16] != b':'
        || !digits(17..19)
    {
        return false;
    }
    let month = value[5..7].parse::<u32>().unwrap_or(0);
    let day = value[8..10].parse::<u32>().unwrap_or(0);
    let hour = value[11..13].parse::<u32>().unwrap_or(99);
    let minute = value[14..16].parse::<u32>().unwrap_or(99);
    let second = value[17..19].parse::<u32>().unwrap_or(99);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let mut rest = &value[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&frac_len) {
            return false;
        }
        rest = &after_dot[frac_len..];
    }
    if rest == "Z" {
        return true;
    }
    let Some(offset) = rest.strip_prefix(['+', '-']) else { return false };
    let ob = offset.as_bytes();
    ob.len() == 5
        && ob[0..2].iter().all(u8::is_ascii_digit)
        && ob[2] == b':'
        && ob[3..5].iter().all(u8::is_ascii_digit)
        && offset[0..2].parse::<u32>().unwrap_or(99) <= 23
        && offset[3..5].parse::<u32>().unwrap_or(99) <= 59
}

/// `BotCapabilityCatalog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityCatalog {
    /// Catalog revision.
    pub revision: String,
    /// Providers.
    pub providers: Vec<BotProviderOption>,
    /// File scopes.
    pub file_scopes: Vec<BotFileScopeOption>,
    /// Shell availability.
    pub shell_available: bool,
    /// Connections.
    pub connections: Vec<BotCapabilityOption>,
    /// Skills.
    pub skills: Vec<BotCapabilityOption>,
    /// Skills gate; omitted means enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills_enabled: Option<bool>,
    /// Other ordinary capabilities.
    pub other_capabilities: Vec<BotCapabilityOption>,
    /// Notice status.
    pub notice: Value,
}

/// `BotCustomSelection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCustomSelection {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
    /// File scope ids.
    pub file_scope_ids: Vec<String>,
    /// Shell enabled.
    pub shell_enabled: bool,
    /// Connection ids.
    pub connection_ids: Vec<String>,
    /// Skill ids.
    pub skill_ids: Vec<String>,
    /// Ordinary capability ids.
    pub other_capability_ids: Vec<String>,
}

/// `BotAccessUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAccessUpdate {
    /// Full access.
    Full {
        /// Catalog revision.
        catalog_revision: String,
        /// Optional explicit model selection.
        provider_id: Option<String>,
        /// Optional explicit model selection.
        model_id: Option<String>,
        /// Explicit web search authority.
        web_search_enabled: Option<bool>,
        /// Absent vs null vs selection.
        vision_model: Option<Option<BotModelSelection>>,
    },
    /// Custom access.
    Custom {
        /// Catalog revision.
        catalog_revision: String,
        /// Custom selection.
        custom: BotCustomSelection,
        /// Absent vs null vs selection.
        vision_model: Option<Option<BotModelSelection>>,
    },
}

impl BotAccessUpdate {
    /// The catalog revision.
    pub fn catalog_revision(&self) -> &str {
        match self {
            Self::Full { catalog_revision, .. } | Self::Custom { catalog_revision, .. } => catalog_revision,
        }
    }

    /// The vision model change, if present.
    pub fn vision_model(&self) -> Option<Option<&BotModelSelection>> {
        match self {
            Self::Full { vision_model, .. } | Self::Custom { vision_model, .. } => {
                vision_model.as_ref().map(|v| v.as_ref())
            }
        }
    }

    /// Whether this is full access.
    pub fn is_full(&self) -> bool {
        matches!(self, Self::Full { .. })
    }
}

/// `BotAccessView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAccessView {
    /// Bot id.
    pub bot_id: String,
    /// Revision.
    pub revision: String,
    /// Policy epoch string (`epoch:<n>`).
    pub policy_epoch: String,
    /// Summary.
    pub summary: String,
    /// `full` or `custom`.
    pub access_mode: String,
    /// Custom selection when custom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<BotCustomSelection>,
}

/// `BotChatAccessUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatAccessUpdate {
    /// Inherit from Bot.
    Inherit {
        /// Catalog revision.
        catalog_revision: String,
        /// Expected Bot policy revision.
        expected_bot_policy_revision: String,
    },
    /// Custom chat reduction.
    Custom {
        /// Catalog revision.
        catalog_revision: String,
        /// Expected Bot policy revision.
        expected_bot_policy_revision: String,
        /// Custom selection.
        custom: BotCustomSelection,
    },
}

impl BotChatAccessUpdate {
    /// Catalog revision.
    pub fn catalog_revision(&self) -> &str {
        match self {
            Self::Inherit { catalog_revision, .. } | Self::Custom { catalog_revision, .. } => catalog_revision,
        }
    }

    /// Expected Bot policy revision.
    pub fn expected_bot_policy_revision(&self) -> &str {
        match self {
            Self::Inherit { expected_bot_policy_revision, .. } | Self::Custom { expected_bot_policy_revision, .. } => {
                expected_bot_policy_revision
            }
        }
    }

    /// Whether this is a custom reduction.
    pub fn is_custom(&self) -> bool {
        matches!(self, Self::Custom { .. })
    }
}

/// `BotChatAccessView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatAccessView {
    /// Chat id.
    pub chat_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Revision.
    pub revision: String,
    /// Bot policy revision.
    pub bot_policy_revision: String,
    /// Summary.
    pub summary: String,
    /// `inherit` or `custom`.
    pub mode: String,
    /// Custom selection when custom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<BotCustomSelection>,
}

/// `BotNoticeAcknowledgement`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotNoticeAcknowledgement {
    /// The decision.
    pub decision: BotNoticeDecision,
}

/// `isBoundedBotText`.
pub fn is_bounded_bot_text(value: &str, maximum_scalars: usize, allow_empty: bool) -> bool {
    if !allow_empty && value.is_empty() {
        return false;
    }
    value.chars().count() <= maximum_scalars
}

/// `isPathSafeBotCapabilityId` (capability-local form taking a string).
pub fn is_path_safe_id(value: &str, maximum_scalars: usize) -> bool {
    is_bounded_bot_text(value, maximum_scalars, false)
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `isPathSafeBotCapabilityId` with the default limit.
pub fn is_path_safe_bot_capability_id(value: &str) -> bool {
    is_path_safe_id(value, limits::OPAQUE_ID_CHARS)
}

/// `assertBotIdentity` returning the validation error.
pub fn assert_bot_identity(value: &str, kind: &str) -> CapResult<String> {
    let maximum = if kind == "bot" { limits::BOT_ID_CHARS } else { limits::CHAT_ID_CHARS };
    if !is_path_safe_id(value, maximum) {
        return Err(CapabilityError::Validation(format!("Invalid Bot {kind} identity.")));
    }
    Ok(value.to_owned())
}

/// `assertBotRevision`.
pub fn assert_bot_revision(value: &str, label: &str) -> CapResult<String> {
    if !is_path_safe_id(value, limits::REVISION_CHARS) {
        return Err(CapabilityError::Validation(format!("Invalid Bot {label}.")));
    }
    Ok(value.to_owned())
}

fn parse_unique_opaque_ids(value: Option<&Value>, maximum: usize, label: &str) -> CapResult<Vec<String>> {
    let Some(Value::Array(items)) = value else {
        return Err(CapabilityError::Validation(format!("Invalid Bot {label}.")));
    };
    if items.len() > maximum {
        return Err(CapabilityError::Validation(format!("Invalid Bot {label}.")));
    }
    let mut out = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for entry in items {
        let Some(text) = entry.as_str() else {
            return Err(CapabilityError::Validation(format!("Invalid Bot {label}.")));
        };
        if !is_path_safe_bot_capability_id(text) || !seen.insert(text.to_owned()) {
            return Err(CapabilityError::Validation(format!("Invalid Bot {label}.")));
        }
        out.push(text.to_owned());
    }
    Ok(out)
}

fn has_exact_keys(map: &Map<String, Value>, required: &[&str], optional: &[&str]) -> bool {
    for key in map.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return false;
        }
    }
    required.iter().all(|key| map.contains_key(*key))
}

/// `parseBotCustomSelection`.
pub fn parse_bot_custom_selection(value: &Value) -> CapResult<BotCustomSelection> {
    let Some(map) = value.as_object() else {
        return Err(CapabilityError::Validation("Invalid Bot Custom access selection.".to_owned()));
    };
    let required =
        ["providerId", "modelId", "fileScopeIds", "shellEnabled", "connectionIds", "skillIds", "otherCapabilityIds"];
    if !has_exact_keys(map, &required, &[]) || map.len() != 7 {
        return Err(CapabilityError::Validation("Invalid Bot Custom access selection.".to_owned()));
    }
    let provider_id = map.get("providerId").and_then(Value::as_str).unwrap_or("");
    let model_id = map.get("modelId").and_then(Value::as_str).unwrap_or("");
    let shell_enabled = map.get("shellEnabled").and_then(Value::as_bool);
    if !is_bounded_bot_text(provider_id, limits::PROVIDER_ID_CHARS, false)
        || !is_bounded_bot_text(model_id, limits::MODEL_ID_CHARS, false)
        || shell_enabled.is_none()
    {
        return Err(CapabilityError::Validation("Invalid Bot Custom access selection.".to_owned()));
    }
    Ok(BotCustomSelection {
        provider_id: provider_id.to_owned(),
        model_id: model_id.to_owned(),
        file_scope_ids: parse_unique_opaque_ids(map.get("fileScopeIds"), limits::FILE_SCOPES, "Custom file scopes")?,
        shell_enabled: shell_enabled.unwrap_or(false),
        connection_ids: parse_unique_opaque_ids(map.get("connectionIds"), limits::CONNECTIONS, "Custom connections")?,
        skill_ids: parse_unique_opaque_ids(map.get("skillIds"), limits::SKILLS, "Custom skills")?,
        other_capability_ids: parse_unique_opaque_ids(
            map.get("otherCapabilityIds"),
            limits::OTHER_CAPABILITIES,
            "Custom capabilities",
        )?,
    })
}

fn valid_model_selection_value(value: &Value) -> bool {
    let Some(map) = value.as_object() else { return false };
    has_exact_keys(map, &["providerId", "modelId"], &[])
        && map.len() == 2
        && map
            .get("providerId")
            .and_then(Value::as_str)
            .is_some_and(|v| is_bounded_bot_text(v, limits::PROVIDER_ID_CHARS, false))
        && map
            .get("modelId")
            .and_then(Value::as_str)
            .is_some_and(|v| is_bounded_bot_text(v, limits::MODEL_ID_CHARS, false))
}

fn parse_nullable_model_selection(value: &Value) -> CapResult<BotModelSelection> {
    if let Some(map) = value.as_object()
        && has_exact_keys(map, &["providerId", "modelId"], &[])
        && map.len() == 2
    {
        let provider_id = map.get("providerId").and_then(Value::as_str).unwrap_or("").to_owned();
        let model_id = map.get("modelId").and_then(Value::as_str).unwrap_or("").to_owned();
        if is_bounded_bot_text(&provider_id, limits::PROVIDER_ID_CHARS, false)
            && is_bounded_bot_text(&model_id, limits::MODEL_ID_CHARS, false)
        {
            return Ok(BotModelSelection { provider_id, model_id });
        }
    }
    Err(CapabilityError::Validation("Invalid Bot companion vision model.".to_owned()))
}

fn parse_optional_vision_model(map: &Map<String, Value>) -> CapResult<Option<Option<BotModelSelection>>> {
    if !map.contains_key("visionModel") {
        return Ok(None);
    }
    let value = map.get("visionModel").unwrap_or(&Value::Null);
    if value.is_null() {
        return Ok(Some(None));
    }
    Ok(Some(Some(parse_nullable_model_selection(value)?)))
}

/// `parseBotAccessUpdate`.
pub fn parse_bot_access_update(value: &Value) -> CapResult<BotAccessUpdate> {
    let Some(map) = value.as_object() else {
        return Err(CapabilityError::Validation("Invalid Bot access update.".to_owned()));
    };
    if map.get("accessMode").and_then(Value::as_str) == Some("full") {
        let has_provider = map.contains_key("providerId");
        let has_model = map.contains_key("modelId");
        let allowed = [
            "accessMode",
            "catalogRevision",
            "confirmedForeground",
            "providerId",
            "modelId",
            "webSearchEnabled",
            "visionModel",
        ];
        let invalid = !has_exact_keys(map, &[], &allowed)
            || map.get("confirmedForeground").and_then(Value::as_bool) != Some(true)
            || has_provider != has_model
            || (has_provider
                && (!map
                    .get("providerId")
                    .and_then(Value::as_str)
                    .is_some_and(|v| is_bounded_bot_text(v, limits::PROVIDER_ID_CHARS, false))
                    || !map
                        .get("modelId")
                        .and_then(Value::as_str)
                        .is_some_and(|v| is_bounded_bot_text(v, limits::MODEL_ID_CHARS, false))))
            || map.get("webSearchEnabled").is_some_and(|v| !v.is_boolean())
            || map.get("visionModel").is_some_and(|v| !v.is_null() && !valid_model_selection_value(v));
        if invalid {
            return Err(CapabilityError::Validation("Full Access requires foreground confirmation.".to_owned()));
        }
        let catalog_revision =
            assert_bot_revision(map.get("catalogRevision").and_then(Value::as_str).unwrap_or(""), "catalog revision")?;
        return Ok(BotAccessUpdate::Full {
            catalog_revision,
            provider_id: map.get("providerId").and_then(Value::as_str).map(str::to_owned),
            model_id: map.get("modelId").and_then(Value::as_str).map(str::to_owned),
            web_search_enabled: map.get("webSearchEnabled").and_then(Value::as_bool),
            vision_model: parse_optional_vision_model(map)?,
        });
    }
    if map.get("accessMode").and_then(Value::as_str) != Some("custom")
        || !has_exact_keys(map, &[], &["accessMode", "catalogRevision", "custom", "visionModel"])
        || map.get("visionModel").is_some_and(|v| !v.is_null() && !valid_model_selection_value(v))
    {
        return Err(CapabilityError::Validation("Invalid Bot access update.".to_owned()));
    }
    let catalog_revision =
        assert_bot_revision(map.get("catalogRevision").and_then(Value::as_str).unwrap_or(""), "catalog revision")?;
    let custom = parse_bot_custom_selection(map.get("custom").unwrap_or(&Value::Null))?;
    Ok(BotAccessUpdate::Custom { catalog_revision, custom, vision_model: parse_optional_vision_model(map)? })
}

/// `parseBotChatAccessUpdate`.
pub fn parse_bot_chat_access_update(value: &Value) -> CapResult<BotChatAccessUpdate> {
    let Some(map) = value.as_object() else {
        return Err(CapabilityError::Validation("Invalid Bot chat access update.".to_owned()));
    };
    if map.get("mode").and_then(Value::as_str) == Some("inherit") {
        if !has_exact_keys(map, &[], &["mode", "catalogRevision", "expectedBotPolicyRevision"]) || map.len() != 3 {
            return Err(CapabilityError::Validation("Invalid inherited Bot chat access update.".to_owned()));
        }
        return Ok(BotChatAccessUpdate::Inherit {
            catalog_revision: assert_bot_revision(
                map.get("catalogRevision").and_then(Value::as_str).unwrap_or(""),
                "catalog revision",
            )?,
            expected_bot_policy_revision: assert_bot_revision(
                map.get("expectedBotPolicyRevision").and_then(Value::as_str).unwrap_or(""),
                "expected policy revision",
            )?,
        });
    }
    if map.get("mode").and_then(Value::as_str) != Some("custom")
        || !has_exact_keys(map, &[], &["mode", "catalogRevision", "expectedBotPolicyRevision", "custom"])
        || map.len() != 4
    {
        return Err(CapabilityError::Validation("Invalid Custom Bot chat access update.".to_owned()));
    }
    Ok(BotChatAccessUpdate::Custom {
        catalog_revision: assert_bot_revision(
            map.get("catalogRevision").and_then(Value::as_str).unwrap_or(""),
            "catalog revision",
        )?,
        expected_bot_policy_revision: assert_bot_revision(
            map.get("expectedBotPolicyRevision").and_then(Value::as_str).unwrap_or(""),
            "expected policy revision",
        )?,
        custom: parse_bot_custom_selection(map.get("custom").unwrap_or(&Value::Null))?,
    })
}

/// `parseBotNoticeAcknowledgement`.
pub fn parse_bot_notice_acknowledgement(value: &Value) -> CapResult<BotNoticeAcknowledgement> {
    let Some(map) = value.as_object() else {
        return Err(CapabilityError::Validation("Invalid Bot access notice acknowledgement.".to_owned()));
    };
    let valid = has_exact_keys(map, &[], &["version", "decision", "confirmedForeground"])
        && map.len() == 3
        && map.get("version").and_then(Value::as_str) == Some(BOT_FULL_ACCESS_NOTICE_VERSION)
        && map.get("decision").and_then(Value::as_str).and_then(BotNoticeDecision::parse).is_some()
        && map.get("confirmedForeground").and_then(Value::as_bool) == Some(true);
    if !valid {
        return Err(CapabilityError::Validation("Invalid Bot access notice acknowledgement.".to_owned()));
    }
    Ok(BotNoticeAcknowledgement {
        decision: map
            .get("decision")
            .and_then(Value::as_str)
            .and_then(BotNoticeDecision::parse)
            .unwrap_or(BotNoticeDecision::ContinueFull),
    })
}

/// `cloneBotCustomSelection`.
pub fn clone_bot_custom_selection(selection: &BotCustomSelection) -> BotCustomSelection {
    selection.clone()
}

/// `botFileScopeSelectionIsCoherent`.
pub fn bot_file_scope_selection_is_coherent(file_scope_ids: &[String], file_scopes: &[BotFileScopeOption]) -> bool {
    let mut kinds = Vec::new();
    for id in file_scope_ids {
        let Some(scope) = file_scopes.iter().find(|scope| &scope.id == id) else {
            return false;
        };
        kinds.push(scope.kind);
    }
    let full = kinds.iter().filter(|k| **k == BotFileScopeKind::FullMac).count();
    let home = kinds.iter().filter(|k| **k == BotFileScopeKind::BotHome).count();
    let approved = kinds.iter().filter(|k| **k == BotFileScopeKind::ApprovedLocation).count();
    if full > 0 {
        return full == 1 && kinds.len() == 1;
    }
    if approved > 0 {
        return home == 1;
    }
    home <= 1
}

/// `nextBotFileScopeIds`.
pub fn next_bot_file_scope_ids(
    file_scope_ids: &[String],
    file_scopes: &[BotFileScopeOption],
    id: &str,
    enabled: bool,
) -> Vec<String> {
    let Some(option) = file_scopes.iter().find(|scope| scope.id == id) else {
        return file_scope_ids.to_vec();
    };
    let mut selected: Vec<String> = file_scope_ids.to_vec();
    let remove_kind = |selected: &mut Vec<String>, kind: BotFileScopeKind| {
        for scope in file_scopes {
            if scope.kind == kind {
                selected.retain(|entry| entry != &scope.id);
            }
        }
    };
    if !enabled {
        selected.retain(|entry| entry != id);
        if option.kind == BotFileScopeKind::BotHome {
            remove_kind(&mut selected, BotFileScopeKind::ApprovedLocation);
        }
        return selected;
    }
    if option.kind == BotFileScopeKind::FullMac {
        return vec![id.to_owned()];
    }
    remove_kind(&mut selected, BotFileScopeKind::FullMac);
    if !selected.iter().any(|entry| entry == id) {
        selected.push(id.to_owned());
    }
    if option.kind == BotFileScopeKind::ApprovedLocation
        && let Some(home) = file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome)
        && !selected.iter().any(|entry| entry == &home.id)
    {
        selected.push(home.id.clone());
    }
    selected
}

fn is_subset_of(values: &[String], allowed: &[String]) -> bool {
    values.iter().all(|value| allowed.contains(value))
}

/// `botCustomSelectionIsSubset`.
pub fn bot_custom_selection_is_subset(
    candidate: &BotCustomSelection,
    ceiling: &BotCustomSelection,
    file_scopes: Option<&[BotFileScopeOption]>,
) -> bool {
    let raw_file_subset = is_subset_of(&candidate.file_scope_ids, &ceiling.file_scope_ids);
    let ceiling_has_full_mac = file_scopes.is_some_and(|scopes| {
        scopes.iter().any(|scope| scope.kind == BotFileScopeKind::FullMac && ceiling.file_scope_ids.contains(&scope.id))
    });
    candidate.provider_id == ceiling.provider_id
        && candidate.model_id == ceiling.model_id
        && (!candidate.shell_enabled || ceiling.shell_enabled)
        && (raw_file_subset || ceiling_has_full_mac)
        && is_subset_of(&candidate.connection_ids, &ceiling.connection_ids)
        && is_subset_of(&candidate.skill_ids, &ceiling.skill_ids)
        && is_subset_of(&candidate.other_capability_ids, &ceiling.other_capability_ids)
}

/// `botCustomSelectionsEqual`.
pub fn bot_custom_selections_equal(left: &BotCustomSelection, right: &BotCustomSelection) -> bool {
    bot_custom_selection_is_subset(left, right, None) && bot_custom_selection_is_subset(right, left, None)
}

/// `botCustomSelectionNarrows`.
pub fn bot_custom_selection_narrows(previous: &BotCustomSelection, next: &BotCustomSelection) -> bool {
    !bot_custom_selection_is_subset(previous, next, None)
}

/// `intersectBotCustomSelections`.
pub fn intersect_bot_custom_selections(
    chat: &BotCustomSelection,
    bot: &BotCustomSelection,
    file_scopes: Option<&[BotFileScopeOption]>,
) -> BotCustomSelection {
    let intersection = |left: &[String], right: &[String]| -> Vec<String> {
        left.iter().filter(|value| right.contains(value)).cloned().collect()
    };
    let includes_full = |selection: &BotCustomSelection| -> bool {
        file_scopes.is_some_and(|scopes| {
            scopes
                .iter()
                .any(|scope| scope.kind == BotFileScopeKind::FullMac && selection.file_scope_ids.contains(&scope.id))
        })
    };
    let file_scope_ids = if includes_full(bot) {
        chat.file_scope_ids.clone()
    } else if includes_full(chat) {
        bot.file_scope_ids.clone()
    } else {
        intersection(&chat.file_scope_ids, &bot.file_scope_ids)
    };
    BotCustomSelection {
        provider_id: bot.provider_id.clone(),
        model_id: bot.model_id.clone(),
        file_scope_ids,
        shell_enabled: chat.shell_enabled && bot.shell_enabled,
        connection_ids: intersection(&chat.connection_ids, &bot.connection_ids),
        skill_ids: intersection(&chat.skill_ids, &bot.skill_ids),
        other_capability_ids: intersection(&chat.other_capability_ids, &bot.other_capability_ids),
    }
}

/// `validateSelectionAgainstCatalog` options.
#[derive(Debug, Clone, Default)]
pub struct SelectionValidationOptions {
    /// Require options to be available (default true).
    pub require_available: Option<bool>,
    /// Retained skill ids when the skills gate is closed.
    pub retained_skill_ids: Option<Vec<String>>,
}

/// `validateSelectionAgainstCatalog`.
pub fn validate_selection_against_catalog(
    selection: &BotCustomSelection,
    catalog: &BotCapabilityCatalog,
    options: &SelectionValidationOptions,
) -> CapResult<()> {
    let require_available = options.require_available.unwrap_or(true);
    let require_options =
        |ids: &[String], choices_available: &dyn Fn(&str) -> Option<bool>, label: &str| -> CapResult<()> {
            for id in ids {
                match choices_available(id) {
                    Some(available) if !require_available || available => {}
                    _ => {
                        return Err(CapabilityError::Validation(format!(
                            "Bot Custom access contains an unavailable {label}."
                        )));
                    }
                }
            }
            Ok(())
        };
    let provider = catalog.providers.iter().find(|p| p.id == selection.provider_id);
    let model = provider.and_then(|p| p.models.iter().find(|m| m.id == selection.model_id));
    if provider.is_none()
        || model.is_none()
        || (require_available
            && (!provider.map(|p| p.available).unwrap_or(false) || !model.map(|m| m.available).unwrap_or(false)))
    {
        return Err(CapabilityError::Validation("Bot Custom access contains an unavailable AI connection.".to_owned()));
    }
    if require_available && selection.shell_enabled && !catalog.shell_available {
        return Err(CapabilityError::Validation("Bot Custom access enables unavailable shell access.".to_owned()));
    }
    require_options(
        &selection.file_scope_ids,
        &|id| catalog.file_scopes.iter().find(|o| o.id == id).map(|o| o.available),
        "file scope",
    )?;
    require_options(
        &selection.connection_ids,
        &|id| catalog.connections.iter().find(|o| o.id == id).map(|o| o.available),
        "connection",
    )?;
    let skills_to_validate: Vec<String> = if catalog.skills_enabled == Some(false) {
        let retained = options.retained_skill_ids.as_deref().unwrap_or(&[]);
        selection.skill_ids.iter().filter(|id| !retained.contains(id)).cloned().collect()
    } else {
        selection.skill_ids.clone()
    };
    if catalog.skills_enabled == Some(false) && !skills_to_validate.is_empty() {
        return Err(CapabilityError::Validation(
            "Skills are disabled. Only saved skill grants may be retained.".to_owned(),
        ));
    }
    require_options(
        &skills_to_validate,
        &|id| catalog.skills.iter().find(|o| o.id == id).map(|o| o.available),
        "skill",
    )?;
    require_options(
        &selection.other_capability_ids,
        &|id| catalog.other_capabilities.iter().find(|o| o.id == id).map(|o| o.available),
        "capability",
    )?;
    Ok(())
}

/// `validateVisionSelectionAgainstCatalog`.
pub fn validate_vision_selection_against_catalog(
    selection: Option<&BotModelSelection>,
    catalog: &BotCapabilityCatalog,
) -> CapResult<()> {
    let Some(selection) = selection else { return Ok(()) };
    let provider = catalog.providers.iter().find(|p| p.id == selection.provider_id);
    let model = provider.and_then(|p| p.models.iter().find(|m| m.id == selection.model_id));
    let valid =
        provider.is_some_and(|p| p.available) && model.is_some_and(|m| m.available && m.supports_images == Some(true));
    if !valid {
        return Err(CapabilityError::Validation(
            "Choose an available image-capable model for image understanding.".to_owned(),
        ));
    }
    Ok(())
}

/// Re-export existing base limits used by callers that expect `capability_limits`.
pub mod shared_limits {
    pub use crate::types::capability_limits::*;
}
