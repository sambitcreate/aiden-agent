//! Public access-request cards and their parsers (`renderer/shared/bot-access-requests.ts`).
//!
//! Main-only persisted authorization stays on the host; the public card projection omits it.

use aiden_json::{Object, Value};

use super::capabilities::is_bounded_bot_text_str;
use super::computer_noun::{local_computer_noun_str, runtime_computer_platform};
use super::handoffs::without_bot_handoff_controls;
use super::util::{has_exact_keys, js_trim, well_formed_js_string};

/// `BOT_REQUEST_ACCESS_TOOL_NAME`.
pub const BOT_REQUEST_ACCESS_TOOL_NAME: &str = "request_access";
/// `BOT_ACCESS_WHY_MAX_CHARS`.
pub const BOT_ACCESS_WHY_MAX_CHARS: usize = 400;
/// `BOT_ACCESS_PATH_MAX_BYTES`.
pub const BOT_ACCESS_PATH_MAX_BYTES: usize = 4_096;
/// `BOT_ACCESS_LABEL_MAX_CHARS`.
pub const BOT_ACCESS_LABEL_MAX_CHARS: usize = 120;
/// `BOT_ACCESS_PLACE_MAX_CHARS`.
pub const BOT_ACCESS_PLACE_MAX_CHARS: usize = 512;
/// `BOT_RUN_ACCESS_LOCATION_ID`.
pub const BOT_RUN_ACCESS_LOCATION_ID: &str = "run.access";
/// `BOT_RUN_ACCESS_LOCATION_LABEL`.
pub const BOT_RUN_ACCESS_LOCATION_LABEL: &str = "Allowed for this task";
/// `BOT_WHOLE_MAC_REQUEST`.
pub const BOT_WHOLE_MAC_REQUEST: &str = "whole_mac";

/// `BotAccessTarget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotAccessTarget {
    /// `"folder"`.
    Folder,
    /// `"whole_mac"`.
    WholeMac,
}

impl BotAccessTarget {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::WholeMac => "whole_mac",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "folder" => Some(Self::Folder),
            "whole_mac" => Some(Self::WholeMac),
            _ => None,
        }
    }
}

/// `BotAccessChoice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotAccessChoice {
    /// `"once"`.
    Once,
    /// `"always"`.
    Always,
    /// `"not_now"`.
    NotNow,
}

impl BotAccessChoice {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::NotNow => "not_now",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "once" => Some(Self::Once),
            "always" => Some(Self::Always),
            "not_now" => Some(Self::NotNow),
            _ => None,
        }
    }
}

/// `parseBotAccessChoice`.
pub fn parse_bot_access_choice(value: &Value) -> Option<BotAccessChoice> {
    value.as_str().and_then(BotAccessChoice::parse)
}

/// `BotAccessOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotAccessOutcome {
    /// Settled as once.
    Once,
    /// Settled as always.
    Always,
    /// Settled as not now.
    NotNow,
    /// Already allowed.
    AlreadyAllowed,
    /// Declined earlier.
    DeclinedEarlier,
    /// Access changed.
    AccessChanged,
    /// Asked later.
    AskedLater,
}

impl BotAccessOutcome {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::NotNow => "not_now",
            Self::AlreadyAllowed => "already_allowed",
            Self::DeclinedEarlier => "declined_earlier",
            Self::AccessChanged => "access_changed",
            Self::AskedLater => "asked_later",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "once" => Some(Self::Once),
            "always" => Some(Self::Always),
            "not_now" => Some(Self::NotNow),
            "already_allowed" => Some(Self::AlreadyAllowed),
            "declined_earlier" => Some(Self::DeclinedEarlier),
            "access_changed" => Some(Self::AccessChanged),
            "asked_later" => Some(Self::AskedLater),
            _ => None,
        }
    }
}

/// `BotAccessResultDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessResultDetails {
    /// Target.
    pub target: BotAccessTarget,
    /// Card label.
    pub label: String,
    /// Outcome.
    pub outcome: BotAccessOutcome,
}

/// `BotAccessAuthorization.identity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessIdentity {
    /// Filesystem device number.
    pub device: String,
    /// Inode number.
    pub inode: String,
}

/// `BotAccessAuthorization`: main-only persisted authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessAuthorization {
    /// Policy revision.
    pub policy_revision: String,
    /// Authorization request ids.
    pub request_ids: Vec<String>,
    /// Target.
    pub target: BotAccessTarget,
    /// Root path.
    pub root: String,
    /// Folder identity.
    pub identity: Option<BotAccessIdentity>,
    /// Root id.
    pub root_id: Option<String>,
    /// Allowed choices.
    pub choices: Vec<BotAccessChoice>,
    /// Inventory revision.
    pub inventory_revision: Option<String>,
}

/// `BotPendingAccessRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPendingAccessRequest {
    /// Bot id.
    pub bot_id: String,
    /// Durable wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Target.
    pub target: BotAccessTarget,
    /// Card label.
    pub label: String,
    /// Folder place (`~`, `~/…`, or `/…`).
    pub place: Option<String>,
    /// Why the Bot asks.
    pub why: String,
    /// Offered choices in card order.
    pub choices: Vec<BotAccessChoice>,
    /// Repeat-approval count (3..=20 on an Always-eligible folder card).
    pub approval_count: Option<u32>,
}

/// `botAccessChoicesFor`: whole-computer requests are only ever Allow once.
pub fn bot_access_choices_for(target: BotAccessTarget, always_offered: bool) -> Vec<BotAccessChoice> {
    if target == BotAccessTarget::Folder && always_offered {
        vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once]
    } else {
        vec![BotAccessChoice::NotNow, BotAccessChoice::Once]
    }
}

fn all_ascii_alnum_dash(value: &str, maximum: usize) -> bool {
    is_bounded_bot_text_str(value, maximum, false) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn all_ascii_root_id(value: &str) -> bool {
    is_bounded_bot_text_str(value, 128, false)
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn all_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn decimal_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    if value == "0" {
        return true;
    }
    !value.starts_with('0') && value.bytes().all(|b| b.is_ascii_digit())
}

/// `botAccessAuthorizationOf`: parse a main-only persisted authorization, or `None`.
pub fn bot_access_authorization_of(value: &Value) -> Option<BotAccessAuthorization> {
    let v = value.as_object()?;
    let allowed =
        ["policyRevision", "requestIds", "target", "root", "identity", "rootId", "choices", "inventoryRevision"];
    if !has_exact_keys(v, &[], &allowed) {
        return None;
    }
    let policy_revision = v.get("policyRevision").and_then(well_formed_js_string)?;
    if !is_bounded_bot_text_str(policy_revision, 256, false) || js_trim(policy_revision).is_empty() {
        return None;
    }
    let request_values = v.get("requestIds")?.as_array()?;
    if request_values.is_empty() || request_values.len() > 256 {
        return None;
    }
    let mut request_ids: Vec<String> = Vec::with_capacity(request_values.len());
    for value in request_values {
        let id = well_formed_js_string(value)?;
        if !is_bounded_bot_text_str(id, 256, false) || js_trim(id).is_empty() {
            return None;
        }
        if request_ids.iter().any(|seen| seen == id) {
            return None;
        }
        request_ids.push(id.to_owned());
    }
    let target = v.get("target").and_then(Value::as_str).and_then(BotAccessTarget::parse)?;
    let root = v.get("root").and_then(well_formed_js_string)?;
    if !root.starts_with('/') || root.contains('\0') || root.len() > BOT_ACCESS_PATH_MAX_BYTES {
        return None;
    }
    let supplied_choices = v.get("choices").and_then(Value::as_array);
    let always_offered =
        supplied_choices.is_some_and(|choices| choices.iter().any(|choice| choice.as_str() == Some("always")));
    let choices = bot_access_choices_for(target, always_offered);
    let supplied_choices = supplied_choices?;
    if supplied_choices.len() != choices.len()
        || choices.iter().zip(supplied_choices).any(|(choice, supplied)| supplied.as_str() != Some(choice.as_str()))
    {
        return None;
    }
    if let Some(inventory_revision) = v.get("inventoryRevision") {
        let value = well_formed_js_string(inventory_revision)?;
        if !all_lower_hex(value, 64) {
            return None;
        }
    }
    if let Some(root_id) = v.get("rootId") {
        let value = well_formed_js_string(root_id)?;
        if !all_ascii_root_id(value) {
            return None;
        }
    }
    let mut identity = None;
    if target == BotAccessTarget::WholeMac {
        if root != "/" || v.contains_key("rootId") || v.contains_key("identity") {
            return None;
        }
    } else {
        let id = v.get("identity")?.as_object()?;
        if !has_exact_keys(id, &["device", "inode"], &[]) {
            return None;
        }
        let device = id.get("device").and_then(well_formed_js_string)?;
        let inode = id.get("inode").and_then(well_formed_js_string)?;
        if root == "/" || !decimal_id(device) || !decimal_id(inode) {
            return None;
        }
        identity = Some(BotAccessIdentity { device: device.to_owned(), inode: inode.to_owned() });
    }
    Some(BotAccessAuthorization {
        policy_revision: policy_revision.to_owned(),
        request_ids,
        target,
        root: root.to_owned(),
        identity,
        root_id: v.get("rootId").and_then(well_formed_js_string).map(str::to_owned),
        choices,
        inventory_revision: v.get("inventoryRevision").and_then(well_formed_js_string).map(str::to_owned),
    })
}

fn card_text_of(value: Option<&Value>, max: usize) -> Option<String> {
    let raw = value.and_then(|v| v.as_js_string())?;
    if raw.has_lone_surrogates() {
        return None;
    }
    let clean = without_bot_handoff_controls(raw.as_str());
    let clean = js_trim(&clean);
    if clean.is_empty() || !is_bounded_bot_text_str(clean, max, false) {
        return None;
    }
    Some(clean.to_owned())
}

/// `botPendingAccessRequestOf`: strict public card parser.
pub fn bot_pending_access_request_of(value: &Value) -> Option<BotPendingAccessRequest> {
    let v = value.as_object()?;
    let allowed = ["botId", "waitId", "toolCallId", "target", "label", "place", "why", "choices", "approvalCount"];
    if !has_exact_keys(v, &[], &allowed) {
        return None;
    }
    let bot_id = card_text_of(v.get("botId"), 128)?;
    let tool_call_id = card_text_of(v.get("toolCallId"), 256)?;
    let wait_id = well_formed_js_string(v.get("waitId")?)?;
    if !all_ascii_alnum_dash(wait_id, 64) {
        return None;
    }
    let target = BotAccessTarget::parse(v.get("target")?.as_str()?)?;
    let label = card_text_of(v.get("label"), BOT_ACCESS_LABEL_MAX_CHARS)?;
    let why = card_text_of(v.get("why"), BOT_ACCESS_WHY_MAX_CHARS)?;
    let place = match v.get("place") {
        None => None,
        Some(value) => {
            let place = card_text_of(Some(value), BOT_ACCESS_PLACE_MAX_CHARS)?;
            if !(place == "~" || place.starts_with("~/") || place.starts_with('/')) {
                return None;
            }
            Some(place)
        }
    };
    if target == BotAccessTarget::WholeMac && (place.is_some() || !is_bot_whole_computer_label(&label)) {
        return None;
    }
    let supplied_choices = v.get("choices")?.as_array()?;
    let always_offered = supplied_choices.iter().any(|choice| choice.as_str() == Some("always"));
    let choices = bot_access_choices_for(target, always_offered);
    if supplied_choices.len() != choices.len()
        || choices.iter().zip(supplied_choices).any(|(choice, supplied)| supplied.as_str() != Some(choice.as_str()))
    {
        return None;
    }
    let approval_count = match v.get("approvalCount") {
        None => None,
        Some(value) => {
            let count = match value {
                Value::Number(n) if n.is_finite() && n.fract() == 0.0 => Some(*n),
                _ => None,
            };
            let count = count?;
            if target != BotAccessTarget::Folder
                || !choices.contains(&BotAccessChoice::Always)
                || !(3.0..=20.0).contains(&count)
            {
                return None;
            }
            Some(count as u32)
        }
    };
    Some(BotPendingAccessRequest {
        bot_id,
        wait_id: wait_id.to_owned(),
        tool_call_id,
        target,
        label,
        place,
        why,
        choices,
        approval_count,
    })
}

/// `botWholeComputerLabel`: the label for the computer the Bot runs on.
pub fn bot_whole_computer_label(platform: Option<&str>) -> String {
    let platform = match platform {
        Some(platform) => Some(platform),
        None => runtime_computer_platform(),
    };
    format!("your whole {}", local_computer_noun_str(platform))
}

/// `isBotWholeComputerLabel`: clients accept both spellings.
pub fn is_bot_whole_computer_label(label: &str) -> bool {
    label == "your whole Mac" || label == "your whole computer"
}

/// `botAccessCardTitle`.
pub fn bot_access_card_title(bot_name: &str, target: BotAccessTarget, label: &str, platform: Option<&str>) -> String {
    let label = if target != BotAccessTarget::WholeMac || is_bot_whole_computer_label(label) {
        label.to_owned()
    } else {
        bot_whole_computer_label(platform)
    };
    format!("{bot_name} wants to use {label}")
}

/// `botAccessResultLine`.
pub fn bot_access_result_line(details: &BotAccessResultDetails) -> String {
    let label = &details.label;
    match details.outcome {
        BotAccessOutcome::Once => format!("Allowed {label} once"),
        BotAccessOutcome::Always => format!("Always allowed {label}"),
        BotAccessOutcome::NotNow => format!("Not now: {label}"),
        BotAccessOutcome::AlreadyAllowed => format!("Already allowed {label}"),
        BotAccessOutcome::DeclinedEarlier => format!("Already declined {label}"),
        BotAccessOutcome::AccessChanged => format!("Access changed for {label}"),
        BotAccessOutcome::AskedLater => format!("Asked for {label}"),
    }
}

// Keep the JSON shape helpers used by callers constructing request cards.
impl BotPendingAccessRequest {
    /// The public card JSON shape, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("botId", Value::from(self.bot_id.as_str()));
        out.insert("waitId", Value::from(self.wait_id.as_str()));
        out.insert("toolCallId", Value::from(self.tool_call_id.as_str()));
        out.insert("target", Value::from(self.target.as_str()));
        out.insert("label", Value::from(self.label.as_str()));
        if let Some(place) = &self.place {
            out.insert("place", Value::from(place.as_str()));
        }
        out.insert("why", Value::from(self.why.as_str()));
        out.insert("choices", Value::Array(self.choices.iter().map(|choice| Value::from(choice.as_str())).collect()));
        if let Some(count) = self.approval_count {
            out.insert("approvalCount", Value::from(f64::from(count)));
        }
        Value::Object(out)
    }
}
