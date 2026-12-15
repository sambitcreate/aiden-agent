//! "Needs you" items a Bot's host code raises for the person (plan F2):
//! `renderer/shared/bot-issues.ts`.

use aiden_json::{Object, Value};

use super::access_requests::{BOT_ACCESS_LABEL_MAX_CHARS, BotAccessAuthorization, bot_access_authorization_of};
use super::capabilities::is_bounded_bot_text_str;
use super::util::{has_exact_keys, js_trim, well_formed_js_string};

/// `BotIssueKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotIssueKind {
    /// `"preflight_failed"`.
    PreflightFailed,
    /// `"routine_failed"`.
    RoutineFailed,
    /// `"routine_paused"`.
    RoutinePaused,
    /// `"run_stalled"`.
    RunStalled,
    /// `"access_needed"`.
    AccessNeeded,
}

impl BotIssueKind {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PreflightFailed => "preflight_failed",
            Self::RoutineFailed => "routine_failed",
            Self::RoutinePaused => "routine_paused",
            Self::RunStalled => "run_stalled",
            Self::AccessNeeded => "access_needed",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "preflight_failed" => Some(Self::PreflightFailed),
            "routine_failed" => Some(Self::RoutineFailed),
            "routine_paused" => Some(Self::RoutinePaused),
            "run_stalled" => Some(Self::RunStalled),
            "access_needed" => Some(Self::AccessNeeded),
            _ => None,
        }
    }
}

/// `BotIssueAction` settings sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotSettingsSection {
    /// `"model"`.
    Model,
    /// `"access"`.
    Access,
    /// `"connections"`.
    Connections,
    /// `"providers"`.
    Providers,
}

impl BotSettingsSection {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Access => "access",
            Self::Connections => "connections",
            Self::Providers => "providers",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "model" => Some(Self::Model),
            "access" => Some(Self::Access),
            "connections" => Some(Self::Connections),
            "providers" => Some(Self::Providers),
            _ => None,
        }
    }
}

/// `BotIssueAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotIssueAction {
    /// Open Settings on a section.
    OpenSettings {
        /// Section.
        section: BotSettingsSection,
    },
    /// Resume a routine.
    ResumeRoutine {
        /// Routine id.
        routine_id: String,
    },
    /// Stop the run.
    StopRun,
    /// Keep waiting.
    KeepWaiting,
    /// Open the chat.
    OpenChat,
    /// Allow a folder (opt-in access vocabulary).
    AllowFolder,
    /// Dismiss access (opt-in access vocabulary).
    DismissAccess,
}

impl BotIssueAction {
    /// The TS JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        match self {
            Self::OpenSettings { section } => {
                out.insert("kind", Value::from("open_settings"));
                out.insert("section", Value::from(section.as_str()));
            }
            Self::ResumeRoutine { routine_id } => {
                out.insert("kind", Value::from("resume_routine"));
                out.insert("routineId", Value::from(routine_id.as_str()));
            }
            Self::StopRun => {
                out.insert("kind", Value::from("stop_run"));
            }
            Self::KeepWaiting => {
                out.insert("kind", Value::from("keep_waiting"));
            }
            Self::OpenChat => {
                out.insert("kind", Value::from("open_chat"));
            }
            Self::AllowFolder => {
                out.insert("kind", Value::from("allow_folder"));
            }
            Self::DismissAccess => {
                out.insert("kind", Value::from("dismiss_access"));
            }
        }
        Value::Object(out)
    }
}

/// `BotIssueResolution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotIssueResolution {
    /// `"fixed"`.
    Fixed,
    /// `"dismissed"`.
    Dismissed,
    /// `"superseded"`.
    Superseded,
}

impl BotIssueResolution {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Dismissed => "dismissed",
            Self::Superseded => "superseded",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fixed" => Some(Self::Fixed),
            "dismissed" => Some(Self::Dismissed),
            "superseded" => Some(Self::Superseded),
            _ => None,
        }
    }
}

/// `BOT_ISSUE_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotIssueLimits {
    /// Open per Bot.
    pub open_per_bot: usize,
    /// Retained resolved.
    pub retained_resolved: usize,
    /// Title characters.
    pub title_chars: usize,
    /// Body characters.
    pub body_chars: usize,
}

/// `BOT_ISSUE_LIMITS`.
pub const BOT_ISSUE_LIMITS: BotIssueLimits =
    BotIssueLimits { open_per_bot: 8, retained_resolved: 50, title_chars: 80, body_chars: 280 };

/// `BOT_ISSUE_ENTRY_KIND`.
pub const BOT_ISSUE_ENTRY_KIND: &str = "aiden.bot-issue";
/// `BOT_ISSUE_STATUS_ENTRY_KIND`.
pub const BOT_ISSUE_STATUS_ENTRY_KIND: &str = "aiden.bot-issue-status";
/// `BOT_ISSUE_CHANNELS`.
pub const BOT_ISSUE_CHANNELS_ACT: &str = "bots:issues:act";
/// `BOT_ISSUE_CHANNELS.list`.
pub const BOT_ISSUE_CHANNELS_LIST: &str = "bots:issues:list";

/// `BOT_ISSUE_ID_PATTERN.test(value)`: `^[A-Za-z0-9._:-]{1,160}$`.
pub fn is_bot_issue_id(value: &str) -> bool {
    is_bounded_bot_text_str(value, 160, false)
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn record(value: &Value) -> Option<&Object> {
    value.as_object()
}

/// Exactly these keys and no others.
fn exact<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Object> {
    let fields = record(value)?;
    has_exact_keys(fields, &[], keys).then_some(fields)
}

fn text(value: Option<&Value>, limit: usize, allow_empty: bool) -> Option<String> {
    let text = value.and_then(well_formed_js_string)?;
    if text.chars().count() > limit {
        return None;
    }
    if !allow_empty && js_trim(text).is_empty() {
        return None;
    }
    Some(text.to_owned())
}

fn timestamp(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 => Some(*n),
        _ => None,
    }
}

/// `botIssueKindOf`: legacy wire parsers keep their closed vocabulary until explicitly opted in.
pub fn bot_issue_kind_of(value: &Value, access_requests: bool) -> Option<BotIssueKind> {
    let text = value.as_str()?;
    let kind = BotIssueKind::parse(text)?;
    if kind == BotIssueKind::AccessNeeded && !access_requests {
        return None;
    }
    Some(kind)
}

/// `botIssueResolutionOf`.
pub fn bot_issue_resolution_of(value: &Value) -> Option<BotIssueResolution> {
    value.as_str().and_then(BotIssueResolution::parse)
}

/// `botIssueActionOf`: one action exactly as a card offers it.
pub fn bot_issue_action_of(value: &Value, access_requests: bool) -> Option<BotIssueAction> {
    let kind = record(value)?.get("kind").and_then(Value::as_str)?;
    match kind {
        "open_settings" => {
            let fields = exact(value, &["kind", "section"])?;
            let section = fields.get("section").and_then(Value::as_str).and_then(BotSettingsSection::parse)?;
            Some(BotIssueAction::OpenSettings { section })
        }
        "resume_routine" => {
            let fields = exact(value, &["kind", "routineId"])?;
            let routine_id = fields.get("routineId").and_then(well_formed_js_string)?;
            is_bot_issue_id(routine_id).then(|| BotIssueAction::ResumeRoutine { routine_id: routine_id.to_owned() })
        }
        "stop_run" => exact(value, &["kind"]).map(|_| BotIssueAction::StopRun),
        "keep_waiting" => exact(value, &["kind"]).map(|_| BotIssueAction::KeepWaiting),
        "open_chat" => exact(value, &["kind"]).map(|_| BotIssueAction::OpenChat),
        "allow_folder" if access_requests => exact(value, &["kind"]).map(|_| BotIssueAction::AllowFolder),
        "dismiss_access" if access_requests => exact(value, &["kind"]).map(|_| BotIssueAction::DismissAccess),
        _ => None,
    }
}

/// `BotIssue["access"]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotIssueAccess {
    /// Card label.
    pub label: String,
    /// Folder path.
    pub folder_path: Option<String>,
    /// Root id.
    pub root_id: Option<String>,
    /// Main-only authorization.
    pub authorization: BotAccessAuthorization,
}

/// `BotIssue`: a "Needs you" item.
#[derive(Debug, Clone, PartialEq)]
pub struct BotIssue {
    /// Issue id.
    pub id: String,
    /// Bot id.
    pub bot_id: String,
    /// Kind.
    pub kind: BotIssueKind,
    /// Dedupe key.
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Optional routine id.
    pub routine_id: Option<String>,
    /// Private store access data.
    pub access: Option<BotIssueAccess>,
    /// 0–2 actions, in the order the card offers them.
    pub actions: Vec<BotIssueAction>,
    /// Created timestamp.
    pub created_at: f64,
    /// Resolved timestamp.
    pub resolved_at: Option<f64>,
    /// Resolution.
    pub resolution: Option<BotIssueResolution>,
}

/// `botIssueOf`: one stored or projected issue, or `None` when not the current shape.
pub fn bot_issue_of(value: &Value, bot_id: Option<&str>) -> Option<BotIssue> {
    let fields = record(value)?;
    let id = fields.get("id").and_then(well_formed_js_string).filter(|id| is_bot_issue_id(id))?;
    let owner = fields.get("botId").and_then(well_formed_js_string).filter(|id| is_bot_issue_id(id))?;
    if bot_id.is_some_and(|expected| expected != owner) {
        return None;
    }
    let kind = bot_issue_kind_of(fields.get("kind")?, true)?;
    let dedupe_key = text(fields.get("dedupeKey"), 400, false)?;
    let title = text(fields.get("title"), BOT_ISSUE_LIMITS.title_chars, false)?;
    let body = text(fields.get("body"), BOT_ISSUE_LIMITS.body_chars, true)?;
    let created_at = timestamp(fields.get("createdAt"))?;
    let routine_id = match fields.get("routineId") {
        None => None,
        Some(Value::String(s)) if is_bot_issue_id(s.as_str()) => Some(s.as_str().to_owned()),
        Some(_) => return None,
    };
    let raw_actions = fields.get("actions")?.as_array()?;
    if raw_actions.len() > 2 {
        return None;
    }
    let mut actions = Vec::with_capacity(raw_actions.len());
    for item in raw_actions {
        let action = bot_issue_action_of(item, true)?;
        if kind != BotIssueKind::AccessNeeded
            && matches!(action, BotIssueAction::AllowFolder | BotIssueAction::DismissAccess)
        {
            return None;
        }
        actions.push(action);
    }
    let resolved_at = match fields.get("resolvedAt") {
        None => None,
        Some(_) => Some(timestamp(fields.get("resolvedAt"))?),
    };
    let access = if let Some(raw_access) = fields.get("access") {
        let value = exact(raw_access, &["label", "folderPath", "rootId", "authorization"])?;
        let authorization = bot_access_authorization_of(value.get("authorization")?)?;
        let label = text(value.get("label"), BOT_ACCESS_LABEL_MAX_CHARS, false)?;
        if kind != BotIssueKind::AccessNeeded {
            return None;
        }
        let folder_path = match value.get("folderPath") {
            None => None,
            Some(Value::String(path)) => {
                let root_id = value.get("rootId").and_then(Value::as_str);
                if authorization.target != super::access_requests::BotAccessTarget::Folder
                    || path.as_str() != authorization.root
                    || !authorization.choices.contains(&super::access_requests::BotAccessChoice::Always)
                    || root_id != authorization.root_id.as_deref()
                {
                    return None;
                }
                Some(path.as_str().to_owned())
            }
            Some(_) => return None,
        };
        if value.contains_key("rootId") && folder_path.is_none() {
            return None;
        }
        let root_id = match value.get("rootId") {
            None => None,
            Some(Value::String(root_id)) => Some(root_id.as_str().to_owned()),
            Some(_) => return None,
        };
        Some(BotIssueAccess { label, folder_path, root_id, authorization })
    } else {
        None
    };
    let resolution = match fields.get("resolution") {
        None => None,
        Some(value) => Some(bot_issue_resolution_of(value)?),
    };
    if resolved_at.is_some() != resolution.is_some() {
        return None;
    }
    Some(BotIssue {
        id: id.to_owned(),
        bot_id: owner.to_owned(),
        kind,
        dedupe_key,
        title,
        body,
        routine_id,
        access,
        actions,
        created_at,
        resolved_at,
        resolution,
    })
}

/// `BotIssueStatusEntryData`: what a settled issue's status entry records.
#[derive(Debug, Clone, PartialEq)]
pub struct BotIssueStatusEntryData {
    /// Issue id.
    pub issue_id: String,
    /// Resolution.
    pub resolution: BotIssueResolution,
    /// Resolved timestamp.
    pub resolved_at: Option<f64>,
}

/// `botIssueStatusOf`: one status entry, or `None` when not the current shape.
pub fn bot_issue_status_of(value: &Value) -> Option<BotIssueStatusEntryData> {
    let fields = record(value)?;
    let issue_id = fields.get("issueId").and_then(well_formed_js_string).filter(|id| is_bot_issue_id(id))?;
    let resolution = bot_issue_resolution_of(fields.get("resolution")?)?;
    let resolved_at = match fields.get("resolvedAt") {
        None => None,
        Some(_) => Some(timestamp(fields.get("resolvedAt"))?),
    };
    Some(BotIssueStatusEntryData { issue_id: issue_id.to_owned(), resolution, resolved_at })
}
