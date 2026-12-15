//! Bot plan data model: `renderer/shared/bot-plans.ts`, `renderer/shared/bot-access-requests.ts`,
//! `renderer/shared/bot-handoffs.ts` (control filtering), and the parts of
//! `renderer/shared/bot-activity.ts` the plan validator uses.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::types::is_path_safe_bot_capability_id;

/// `BOT_PROPOSE_PLAN_TOOL_NAME`.
pub const BOT_PROPOSE_PLAN_TOOL_NAME: &str = "propose_plan";
/// `BOT_PLAN_STEP_TOOL_NAME`.
pub const BOT_PLAN_STEP_TOOL_NAME: &str = "plan_step";
/// `BOT_PLAN_MAX_MS`.
pub const BOT_PLAN_MAX_MS: i64 = 3_600_000;
/// `BOT_PLAN_ENDED_SHOWN_MS`.
pub const BOT_PLAN_ENDED_SHOWN_MS: i64 = 1_800_000;
/// `BOT_REQUEST_ACCESS_TOOL_NAME`.
pub const BOT_REQUEST_ACCESS_TOOL_NAME: &str = "request_access";
/// `BOT_RUN_ACCESS_LOCATION_ID`.
pub const BOT_RUN_ACCESS_LOCATION_ID: &str = "run.access";
/// `BOT_RUN_ACCESS_LOCATION_LABEL`.
pub const BOT_RUN_ACCESS_LOCATION_LABEL: &str = "Allowed for this task";
/// `BOT_RUN_SAVED_LOCATION_ID`.
pub const BOT_RUN_SAVED_LOCATION_ID: &str = "run.saved";
/// `BOT_RUN_SAVED_LOCATION_LABEL`.
pub const BOT_RUN_SAVED_LOCATION_LABEL: &str = "Folder approved in this task";
/// `BOT_WHOLE_MAC_REQUEST`.
pub const BOT_WHOLE_MAC_REQUEST: &str = "whole_mac";
/// `BOT_ACCESS_PATH_MAX_BYTES`.
pub const BOT_ACCESS_PATH_MAX_BYTES: usize = 4_096;
/// `BOT_APP_LABEL_CHARS`.
pub const BOT_APP_LABEL_CHARS: usize = 40;

/// `BOT_PLAN_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPlanLimits {
    /// `titleChars`.
    pub title_chars: usize,
    /// `whyChars`.
    pub why_chars: usize,
    /// `steps`.
    pub steps: usize,
    /// `stepChars`.
    pub step_chars: usize,
    /// `covers`.
    pub covers: usize,
    /// `actionChars`.
    pub action_chars: usize,
    /// `toolsPerItem`.
    pub tools_per_item: usize,
    /// `defaultMax`.
    pub default_max: i64,
    /// `maxCeiling`.
    pub max_ceiling: i64,
}

/// `BOT_PLAN_LIMITS`.
pub const BOT_PLAN_LIMITS: BotPlanLimits = BotPlanLimits {
    title_chars: 80,
    why_chars: 300,
    steps: 10,
    step_chars: 200,
    covers: 8,
    action_chars: 60,
    tools_per_item: 5,
    default_max: 10,
    max_ceiling: 25,
};

/// `BotPlanStepStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotPlanStepStatus {
    /// Waiting.
    Pending,
    /// Done.
    Done,
    /// Skipped.
    Skipped,
}

impl BotPlanStepStatus {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }
}

/// `BotPlanStatus` (the live view, including `pending`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotPlanStatus {
    /// Waiting for the person.
    Pending,
    /// Approved and active.
    Active,
    /// Finished.
    Finished,
    /// Stopped.
    Stopped,
    /// Expired.
    Expired,
}

impl BotPlanStatus {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Finished => "finished",
            Self::Stopped => "stopped",
            Self::Expired => "expired",
        }
    }
}

/// The end states a stored record or receipt can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotPlanEndedStatus {
    /// Finished.
    Finished,
    /// Stopped.
    Stopped,
    /// Expired.
    Expired,
}

impl BotPlanEndedStatus {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::Stopped => "stopped",
            Self::Expired => "expired",
        }
    }
}

/// A stored record's status (`active` or an ended state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotPlanRecordStatus {
    /// Active.
    Active,
    /// Finished.
    Finished,
    /// Stopped.
    Stopped,
    /// Expired.
    Expired,
}

impl BotPlanRecordStatus {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Finished => "finished",
            Self::Stopped => "stopped",
            Self::Expired => "expired",
        }
    }

    /// Convert an ended status.
    pub const fn from_ended(status: BotPlanEndedStatus) -> Self {
        match status {
            BotPlanEndedStatus::Finished => Self::Finished,
            BotPlanEndedStatus::Stopped => Self::Stopped,
            BotPlanEndedStatus::Expired => Self::Expired,
        }
    }
}

/// `BotPlanDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotPlanDecision {
    /// Approve the plan.
    Approve,
    /// Decline for now.
    NotNow,
    /// Stop the active plan.
    Stop,
}

/// `BotAccessTarget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotAccessTarget {
    /// One folder.
    Folder,
    /// The whole computer.
    WholeMac,
}

/// `BotAccessChoice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotAccessChoice {
    /// Once.
    Once,
    /// Always.
    Always,
    /// Not now.
    NotNow,
}

/// `file access` (`"read" | "write"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanFileAccess {
    /// Read only.
    Read,
    /// Read and write.
    Write,
}

impl PlanFileAccess {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

/// A pinned directory identity (`{ device, inode }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessIdentity {
    /// Device number as a decimal string.
    pub device: String,
    /// Inode number as a decimal string.
    pub inode: String,
}

/// `BotAccessAuthorization` (`renderer/shared/bot-access-requests.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotAccessAuthorization {
    /// Policy revision the authorization was captured under.
    pub policy_revision: String,
    /// Request ids the authorization belongs to.
    pub request_ids: Vec<String>,
    /// Target kind.
    pub target: BotAccessTarget,
    /// Canonical root path.
    pub root: String,
    /// Pinned directory identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<AccessIdentity>,
    /// Existing approved-root id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    /// Offered choices.
    pub choices: Vec<BotAccessChoice>,
    /// Approved-root inventory revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_revision: Option<String>,
}

fn is_bounded_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.chars().count() <= maximum
}

fn valid_decimal_identity(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some('0') => chars.next().is_none(),
        Some(c) if c.is_ascii_digit() && c != '0' => chars.all(|c| c.is_ascii_digit()) && value.len() <= 64,
        _ => false,
    }
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn is_root_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `botAccessChoicesFor`.
pub fn bot_access_choices_for(target: BotAccessTarget, always_offered: bool) -> Vec<BotAccessChoice> {
    if target == BotAccessTarget::Folder && always_offered {
        vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once]
    } else {
        vec![BotAccessChoice::NotNow, BotAccessChoice::Once]
    }
}

/// `botAccessAuthorizationOf`: validate a dynamic value into an authorization.
pub fn bot_access_authorization_of(value: &serde_json::Value) -> Option<BotAccessAuthorization> {
    let object = value.as_object()?;
    const ALLOWED: [&str; 8] =
        ["policyRevision", "requestIds", "target", "root", "identity", "rootId", "choices", "inventoryRevision"];
    if object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return None;
    }
    let policy_revision = object.get("policyRevision")?.as_str()?;
    if !is_bounded_text(policy_revision, 256) || policy_revision.trim().is_empty() {
        return None;
    }
    let request_ids = object.get("requestIds")?.as_array()?;
    if request_ids.is_empty() || request_ids.len() > 256 {
        return None;
    }
    let mut ids = Vec::with_capacity(request_ids.len());
    let mut seen = BTreeSet::new();
    for id in request_ids {
        let id = id.as_str()?;
        if !is_bounded_text(id, 256) || id.trim().is_empty() || !seen.insert(id.to_owned()) {
            return None;
        }
        ids.push(id.to_owned());
    }
    let target = match object.get("target")?.as_str()? {
        "folder" => BotAccessTarget::Folder,
        "whole_mac" => BotAccessTarget::WholeMac,
        _ => return None,
    };
    let root = object.get("root")?.as_str()?;
    if !root.starts_with('/') || root.contains('\0') || root.len() > BOT_ACCESS_PATH_MAX_BYTES {
        return None;
    }
    let always_offered = object
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|choices| choices.iter().any(|c| c.as_str() == Some("always")));
    let choices = bot_access_choices_for(target, always_offered);
    let supplied: Vec<BotAccessChoice> = object
        .get("choices")?
        .as_array()?
        .iter()
        .map(|c| match c.as_str() {
            Some("not_now") => Some(BotAccessChoice::NotNow),
            Some("always") => Some(BotAccessChoice::Always),
            Some("once") => Some(BotAccessChoice::Once),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if supplied != choices {
        return None;
    }
    let inventory_revision = match object.get("inventoryRevision") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let text = value.as_str()?;
            if !is_hex64(text) {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let root_id = match object.get("rootId") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let text = value.as_str()?;
            if !is_root_id(text) {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let identity_value = object.get("identity");
    let identity = match identity_value {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let id = value.as_object()?;
            if id.len() != 2 || !id.contains_key("device") || !id.contains_key("inode") {
                return None;
            }
            let device = id.get("device")?.as_str()?;
            let inode = id.get("inode")?.as_str()?;
            if !valid_decimal_identity(device) || !valid_decimal_identity(inode) {
                return None;
            }
            Some(AccessIdentity { device: device.to_owned(), inode: inode.to_owned() })
        }
    };
    if target == BotAccessTarget::WholeMac {
        if root != "/" || root_id.is_some() || identity.is_some() {
            return None;
        }
    } else if root == "/" || identity.is_none() {
        return None;
    }
    Some(BotAccessAuthorization {
        policy_revision: policy_revision.to_owned(),
        request_ids: ids,
        target,
        root: root.to_owned(),
        identity,
        root_id,
        choices,
        inventory_revision,
    })
}

/// `isPathSafeBotCapabilityId` at `BOT_LIMITS.idChars`.
pub fn is_path_safe_bot_id(bot_id: &str) -> bool {
    is_path_safe_bot_capability_id(bot_id, crate::types::BOT_ID_CHARS)
}

/// `botDirectoryName`: `<botId>` with characters outside `[A-Za-z0-9_-]` as `~xx` UTF-8 bytes.
pub fn bot_directory_name(bot_id: &str) -> String {
    let mut name = String::new();
    for character in bot_id.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            name.push(character);
            continue;
        }
        let mut buffer = [0u8; 4];
        for byte in character.encode_utf8(&mut buffer).bytes() {
            name.push_str(&format!("~{byte:02x}"));
        }
    }
    name
}

/// `botSessionDirectory`: `<profile>/bots/<dir>`.
pub fn bot_session_directory(profile_dir: &std::path::Path, bot_id: &str) -> std::path::PathBuf {
    profile_dir.join("bots").join(bot_directory_name(bot_id))
}

/// `withoutBotHandoffControls`.
pub fn without_bot_handoff_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        let removed = matches!(
            code,
            0x0000..=0x0008
                | 0x000E..=0x001F
                | 0x007F..=0x009F
                | 0x00AD
                | 0x061C
                | 0x180E
                | 0x200B
                | 0x200E
                | 0x200F
                | 0x202A..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
        );
        if removed {
            continue;
        }
        if code == 0x2028 || code == 0x2029 {
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

/// `localComputerNoun` for the current host.
pub fn local_computer_noun() -> &'static str {
    if cfg!(target_os = "macos") { "Mac" } else { "computer" }
}

/// `BOT_APP_LABEL_CHARS`-bounded `botToolApp` (`renderer/shared/bot-activity.ts`).
pub fn bot_tool_app(tool_name: &str) -> Option<String> {
    if is_browser_tool_name(tool_name) {
        return Some("its browser".to_owned());
    }
    match tool_name {
        "computer" => return Some("its computer".to_owned()),
        "browser" => return Some("its browser".to_owned()),
        _ => {}
    }
    let prefix = mcp_agent_tool_prefix(tool_name)?;
    let base = strip_mcp_prefix_collision(prefix);
    let base = base
        .strip_prefix("mcp_")
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        .map_or(base, |rest| rest);
    let mut label = String::new();
    for word in base.split('_').filter(|word| !word.is_empty()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            if !label.is_empty() {
                label.push(' ');
            }
            label.extend(first.to_uppercase());
            label.push_str(chars.as_str());
        }
    }
    if label.is_empty() {
        return None;
    }
    let points: Vec<char> = label.chars().collect();
    if points.len() > BOT_APP_LABEL_CHARS {
        let truncated: String = points.into_iter().take(BOT_APP_LABEL_CHARS).collect();
        Some(truncated.trim_end().to_owned())
    } else {
        Some(label)
    }
}

fn is_browser_tool_name(tool_name: &str) -> bool {
    let Some(rest) = tool_name.strip_prefix("browser_") else { return false };
    let mut parts = rest.split('_');
    let Some(first) = parts.next() else { return false };
    !first.is_empty()
        && first.bytes().all(|b| b.is_ascii_lowercase())
        && parts.all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase()))
}

fn mcp_agent_tool_prefix(tool_name: &str) -> Option<&str> {
    let (prefix, tool) = tool_name.split_once("__")?;
    let valid_tool = !tool.is_empty() && tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let mut segments = prefix.split('_');
    let first = segments.next()?;
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
        return None;
    }
    if !segments.all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())) {
        return None;
    }
    valid_tool.then_some(prefix)
}

fn strip_mcp_prefix_collision(prefix: &str) -> &str {
    if prefix.len() > 7
        && let Some((head, tail)) = prefix.rsplit_once('_')
        && tail.len() == 6
        && tail.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && !head.is_empty()
    {
        head
    } else {
        prefix
    }
}

/// `BotPlanTool` in a connector item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotPlanTool {
    /// Model-facing tool name.
    pub model_name: String,
    /// Connection source id.
    pub server_id: String,
    /// Server tool name.
    pub remote_name: String,
    /// Display title.
    pub title: String,
}

/// `BotPlanItem`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum BotPlanItem {
    /// A connected-app action.
    Connector {
        /// Item id (`i1`…).
        id: String,
        /// App label.
        app: String,
        /// Action summary.
        action: String,
        /// Exact granted tools.
        tools: Vec<BotPlanTool>,
        /// Use cap.
        max: i64,
    },
    /// A website host.
    Site {
        /// Item id.
        id: String,
        /// Host.
        host: String,
        /// Use cap.
        max: i64,
    },
    /// A folder.
    Files {
        /// Item id.
        id: String,
        /// Canonical path.
        path: String,
        /// Access kind.
        access: PlanFileAccess,
        /// Whether the folder is opened outside fixed access by this plan.
        grant: bool,
    },
    /// The Bot's own folder commands.
    Shell {
        /// Item id.
        id: String,
    },
    /// One of the Bot's Ask-first rules.
    Rule {
        /// Item id.
        id: String,
        /// Rule id.
        rule_id: String,
        /// Rule definition fingerprint.
        rule_fingerprint: String,
        /// Rule label.
        label: String,
        /// Use cap.
        max: i64,
    },
}

impl BotPlanItem {
    /// The item id.
    pub fn id(&self) -> &str {
        match self {
            Self::Connector { id, .. }
            | Self::Site { id, .. }
            | Self::Files { id, .. }
            | Self::Shell { id }
            | Self::Rule { id, .. } => id,
        }
    }

    /// The `max` cap, when the item has one.
    pub fn max(&self) -> Option<i64> {
        match self {
            Self::Connector { max, .. } | Self::Site { max, .. } | Self::Rule { max, .. } => Some(*max),
            Self::Files { .. } | Self::Shell { .. } => None,
        }
    }

    /// The kind name.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Connector { .. } => "connector",
            Self::Site { .. } => "site",
            Self::Files { .. } => "files",
            Self::Shell { .. } => "shell",
            Self::Rule { .. } => "rule",
        }
    }
}

/// `BotPlanAuthorization` (`ports.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotPlanAuthorization {
    /// Bot policy revision.
    pub policy_revision: String,
    /// Full binding revision.
    pub binding_revision: String,
    /// Proposal fingerprint (empty while computing).
    pub proposal_fingerprint: String,
    /// Rule refs captured by the proposal.
    pub rules: Vec<BotPlanRuleRef>,
    /// Outside-folder authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<BotAccessAuthorization>,
}

/// A rule id + fingerprint reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotPlanRuleRef {
    /// Rule id.
    pub id: String,
    /// Rule fingerprint.
    pub fingerprint: String,
}

/// `BotPlanProposal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotPlanProposal {
    /// Title.
    pub title: String,
    /// Why.
    pub why: String,
    /// Steps.
    pub steps: Vec<String>,
    /// Coverage items.
    pub items: Vec<BotPlanItem>,
    /// Captured authorization.
    pub authorization: BotPlanAuthorization,
}

/// `BotPlanValidation`.
#[allow(
    clippy::large_enum_variant,
    reason = "the validated proposal is the common branch and the error branch is small; boxing would add an allocation for every caller"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPlanValidation {
    /// Valid proposal.
    Ok(BotPlanProposal),
    /// Refused with problems.
    Err(Vec<String>),
}

impl BotPlanValidation {
    /// Whether the proposal is valid.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    /// Whether the proposal was refused.
    pub fn is_err(&self) -> bool {
        matches!(self, Self::Err(_))
    }

    /// The proposal when valid.
    pub fn proposal(&self) -> Option<&BotPlanProposal> {
        match self {
            Self::Ok(proposal) => Some(proposal),
            Self::Err(_) => None,
        }
    }

    /// The problems when refused.
    pub fn problems(&self) -> Option<&[String]> {
        match self {
            Self::Ok(_) => None,
            Self::Err(problems) => Some(problems),
        }
    }
}

/// `BotPlanItemView.fileScope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPlanFileScopeView {
    /// Canonical path.
    pub path: String,
    /// Access kind.
    pub access: PlanFileAccess,
    /// Outside grant.
    pub grant: bool,
}

/// `BotPlanItemView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPlanItemView {
    /// Item id.
    pub id: String,
    /// One-line summary.
    pub line: String,
    /// Detail lines.
    pub details: Vec<String>,
    /// Uses reserved so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<i64>,
    /// Use cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    /// Display provenance for file items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_scope: Option<BotPlanFileScopeView>,
}

/// `BotPlanView.steps[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPlanStepView {
    /// Step text.
    pub text: String,
    /// Step status.
    pub status: BotPlanStepStatus,
}

/// `BotPlanView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPlanView {
    /// Plan id.
    pub plan_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Status.
    pub status: BotPlanStatus,
    /// Title.
    pub title: String,
    /// Why.
    pub why: String,
    /// Steps.
    pub steps: Vec<BotPlanStepView>,
    /// Items.
    pub items: Vec<BotPlanItemView>,
    /// Expires at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// Revision.
    pub revision: i64,
    /// Origin description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// `botPlanItemView`.
pub fn bot_plan_item_view(item: &BotPlanItem, used: i64) -> BotPlanItemView {
    match item {
        BotPlanItem::Connector { id, app, action, tools, max } => BotPlanItemView {
            id: id.clone(),
            line: format!("{app} · {action} (up to {max})"),
            details: tools.iter().map(|tool| tool.title.clone()).collect(),
            used: Some(used),
            max: Some(*max),
            file_scope: None,
        },
        BotPlanItem::Site { id, host, max } => BotPlanItemView {
            id: id.clone(),
            line: format!("{host} · click and type (up to {max})"),
            details: vec![format!("Clicks, typing and key presses on {host} and its subdomains")],
            used: Some(used),
            max: Some(*max),
            file_scope: None,
        },
        BotPlanItem::Files { id, path, access, grant } => {
            let verb = if *access == PlanFileAccess::Write { "change" } else { "read" };
            let mut details = vec![path.clone()];
            if *grant {
                let scope = if *access == PlanFileAccess::Write { "Read and change" } else { "Read only" };
                details.push(format!("{scope} · allowed once, for this plan only"));
            }
            BotPlanItemView {
                id: id.clone(),
                line: format!("Files · {verb} {path}{}", if *grant { " for this plan" } else { "" }),
                details,
                used: None,
                max: None,
                file_scope: Some(BotPlanFileScopeView { path: path.clone(), access: *access, grant: *grant }),
            }
        }
        BotPlanItem::Shell { id } => BotPlanItemView {
            id: id.clone(),
            line: "Commands · in its own folder".to_owned(),
            details: Vec::new(),
            used: None,
            max: None,
            file_scope: None,
        },
        BotPlanItem::Rule { id, label, max, .. } => BotPlanItemView {
            id: id.clone(),
            line: format!("Rule · {label} (up to {max})"),
            details: vec![format!("Steps your rule “{label}” would ask about")],
            used: Some(used),
            max: Some(*max),
            file_scope: None,
        },
    }
}

/// `botPlanProgress`.
pub fn bot_plan_progress(view: &BotPlanView) -> (usize, usize) {
    let done = view
        .steps
        .iter()
        .filter(|step| matches!(step.status, BotPlanStepStatus::Done | BotPlanStepStatus::Skipped))
        .count();
    (done, view.steps.len())
}

/// `parseBotPlanResponse`.
pub fn parse_bot_plan_response(value: &serde_json::Value) -> Result<(String, String, BotPlanDecision), String> {
    let object = value.as_object().ok_or_else(|| "Invalid plan response.".to_owned())?;
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != ["botId", "decision", "planId"] {
        return Err("Invalid plan response.".to_owned());
    }
    let bot_id = object.get("botId").and_then(serde_json::Value::as_str).unwrap_or("");
    let plan_id = object.get("planId").and_then(serde_json::Value::as_str).unwrap_or("");
    let decision = match object.get("decision").and_then(serde_json::Value::as_str) {
        Some("approve") => BotPlanDecision::Approve,
        Some("not_now") => BotPlanDecision::NotNow,
        Some("stop") => BotPlanDecision::Stop,
        _ => return Err("Invalid plan response.".to_owned()),
    };
    if !is_path_safe_bot_id(bot_id)
        || plan_id.is_empty()
        || plan_id.len() > 64
        || !plan_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid plan response.".to_owned());
    }
    Ok((bot_id.to_owned(), plan_id.to_owned(), decision))
}

/// `BotPlanCoverCheck.requestIds` matching: whether any of the plan's ids is listed.
pub fn request_ids_intersect(plan_ids: &[String], check_ids: &[Option<String>]) -> bool {
    plan_ids.iter().any(|id| check_ids.iter().any(|candidate| candidate.as_deref() == Some(id.as_str())))
}
