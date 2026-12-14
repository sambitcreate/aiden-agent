//! The internal stream audience a lead chat's started chats run under
//! (`main/services/chat-orchestration/audience.ts`).

const CHAT_AUDIENCE_PREFIX: &str = "chat:";

/// How long a started chat's approval card or question stays open (30 minutes).
pub const CHAT_AUDIENCE_PROMPT_LIFETIME_MS: u64 = 30 * 60 * 1_000;

/// Checks `/^[A-Za-z0-9._-]{1,128}$/u`.
pub fn is_valid_lead_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The audience a lead chat's started chats run under.
pub fn chat_audience(lead_chat_id: &str) -> Result<String, String> {
    if !is_valid_lead_id(lead_chat_id) {
        return Err("Invalid lead chat id.".to_owned());
    }
    Ok(format!("{CHAT_AUDIENCE_PREFIX}{lead_chat_id}"))
}

/// Whether a stream audience or device id is a lead chat's internal audience.
pub fn is_chat_audience(audience_id: &str) -> bool {
    audience_id.starts_with(CHAT_AUDIENCE_PREFIX)
}

/// The lead chat of an internal audience, or `None` for any other audience.
pub fn chat_audience_lead(audience_id: &str) -> Option<&str> {
    let lead = audience_id.strip_prefix(CHAT_AUDIENCE_PREFIX)?;
    is_valid_lead_id(lead).then_some(lead)
}

/// The parts of a paired device record these rules read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudienceDeviceRecord {
    pub id: String,
    pub device_type: Option<String>,
    pub revoked: bool,
}

/// Whether a turn or chat made for this audience counts in product analytics.
/// An outside MCP app's (type `"agent"`) and a lead chat's started chats never
/// do; a phone or paired computer does.
pub fn audience_reports_analytics(audience_id: &str, devices: &[AudienceDeviceRecord]) -> bool {
    if is_chat_audience(audience_id) {
        return false;
    }
    devices.iter().find(|device| device.id == audience_id).and_then(|device| device.device_type.as_deref())
        != Some("agent")
}
