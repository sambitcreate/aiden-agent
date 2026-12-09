//! Keep-going goals contract shared across main, server, and desktop UI
//! (`renderer/shared/goal.ts`).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const GOAL_VERSION: u64 = 1;
pub const MAX_GOAL_OBJECTIVE_CHARS: usize = 2_000;
pub const MAX_GOAL_PROPOSAL_CHARS: usize = 300;
pub const GOAL_MAX_ROUNDS: u32 = 50;
pub const GOAL_CHECK_MAX_ROUNDS: u32 = 5;
pub const MAX_DONE_WHEN_COMMAND_CHARS: usize = 1_000;
pub const GOAL_MAX_STALLS: u32 = 3;
pub const GOAL_MAX_UNUSABLE_REVIEWS: u32 = 2;
pub const GOAL_WAIT_LIMIT_MS: i64 = 30 * 60_000;
pub const GOAL_SETTLE_DELAY_MS: u64 = 1_500;
pub const GOAL_SUBSTANTIAL_TEXT_CHARS: usize = 600;
pub const GOAL_REASON_MAX_CHARS: usize = 300;
pub const PROPOSE_GOAL_TOOL_NAME: &str = "propose_goal";

pub const GOAL_ROUND_BUCKETS: [&str; 6] = ["1", "2-5", "6-10", "11-20", "21-49", "50"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GoalStatus {
    Active,
    Paused,
    NeedsYou,
    Done,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::NeedsYou => "needs-you",
            Self::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "needs-you" => Some(Self::NeedsYou),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GoalSource {
    Slash,
    Menu,
    Proposal,
    Phone,
    Until,
}

impl GoalSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slash => "slash",
            Self::Menu => "menu",
            Self::Proposal => "proposal",
            Self::Phone => "phone",
            Self::Until => "until",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "slash" => Some(Self::Slash),
            "menu" => Some(Self::Menu),
            "proposal" => Some(Self::Proposal),
            "phone" => Some(Self::Phone),
            "until" => Some(Self::Until),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GoalCause {
    Person,
    Asked,
    Stopped,
    Restart,
    Failed,
    RoundLimit,
    Stalled,
    Reviewer,
    WaitLimit,
    Spending,
    AccessChanged,
    ChatClosed,
    Done,
    Blocked,
    Unanswered,
}

impl GoalCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Asked => "asked",
            Self::Stopped => "stopped",
            Self::Restart => "restart",
            Self::Failed => "failed",
            Self::RoundLimit => "round-limit",
            Self::Stalled => "stalled",
            Self::Reviewer => "reviewer",
            Self::WaitLimit => "wait-limit",
            Self::Spending => "spending",
            Self::AccessChanged => "access-changed",
            Self::ChatClosed => "chat-closed",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Unanswered => "unanswered",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "person" => Some(Self::Person),
            "asked" => Some(Self::Asked),
            "stopped" => Some(Self::Stopped),
            "restart" => Some(Self::Restart),
            "failed" => Some(Self::Failed),
            "round-limit" => Some(Self::RoundLimit),
            "stalled" => Some(Self::Stalled),
            "reviewer" => Some(Self::Reviewer),
            "wait-limit" => Some(Self::WaitLimit),
            "spending" => Some(Self::Spending),
            "access-changed" => Some(Self::AccessChanged),
            "chat-closed" => Some(Self::ChatClosed),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "unanswered" => Some(Self::Unanswered),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalCheck {
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRecordV1 {
    pub version: u64,
    pub id: String,
    pub chat_id: String,
    pub objective: String,
    pub status: GoalStatus,
    pub rounds: u32,
    pub max_rounds: u32,
    pub stalls: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<GoalCause>,
    pub source: GoalSource,
    pub set_at: i64,
    pub updated_at: i64,
    pub revision: u64,
    pub boot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<GoalCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_continue_reason: Option<String>,
    pub unusable_reviews: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_wanted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalView {
    pub id: String,
    pub chat_id: String,
    pub objective: String,
    pub status: GoalStatus,
    pub rounds: u32,
    pub max_rounds: u32,
    pub stalls: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<GoalCause>,
    pub source: GoalSource,
    pub set_at: i64,
    pub updated_at: i64,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<GoalCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_wanted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalProposalView {
    pub chat_id: String,
    pub objective: String,
    pub proposed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCommand {
    Set { objective: String },
    Show,
    Pause,
    Resume,
    Clear,
    Invalid { message: String },
}

static CONTROL_OR_LINE_SEP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{Cc}\u{2028}\u{2029}]").unwrap_or_else(|_| unreachable!()));
static FORMAT_CHAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cf}").unwrap_or_else(|_| unreachable!()));

pub fn parse_goal_command(text: &str) -> Option<GoalCommand> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("/goal")?;
    if !rest.is_empty() && !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() {
        return Some(GoalCommand::Show);
    }
    match rest.to_ascii_lowercase().as_str() {
        "pause" => Some(GoalCommand::Pause),
        "resume" => Some(GoalCommand::Resume),
        "clear" => Some(GoalCommand::Clear),
        _ => match validate_goal_objective(rest) {
            Ok(objective) => Some(GoalCommand::Set { objective }),
            Err(message) => Some(GoalCommand::Invalid { message }),
        },
    }
}

pub fn validate_goal_objective(value: &str) -> Result<String, String> {
    let objective = value.trim();
    if objective.is_empty() {
        return Err("Say what the goal is.".to_owned());
    }
    if objective.chars().count() > MAX_GOAL_OBJECTIVE_CHARS {
        return Err("A goal can be up to 2,000 characters.".to_owned());
    }
    Ok(objective.to_owned())
}

pub fn validate_goal_proposal(value: &str) -> Result<String, String> {
    let objective = value.trim();
    if objective.is_empty() {
        return Err("Say what the goal is.".to_owned());
    }
    if CONTROL_OR_LINE_SEP.is_match(objective) {
        return Err("A suggested goal must be one line.".to_owned());
    }
    // Invisible format characters (Cf) are refused except ZWJ (\u{200D}) for emoji.
    if FORMAT_CHAR.find_iter(objective).any(|m| m.as_str() != "\u{200D}") {
        return Err("A suggested goal can't contain invisible characters.".to_owned());
    }
    if objective.chars().count() > MAX_GOAL_PROPOSAL_CHARS {
        return Err(format!("A suggested goal can be up to {MAX_GOAL_PROPOSAL_CHARS} characters."));
    }
    Ok(objective.to_owned())
}

pub fn validate_goal_check(command: &str) -> Option<GoalCheck> {
    let trimmed = command.trim();
    if trimmed.is_empty()
        || trimmed.encode_utf16().count() > MAX_DONE_WHEN_COMMAND_CHARS
        || trimmed.contains(['\r', '\n', '\0'])
    {
        return None;
    }
    Some(GoalCheck { command: trimmed.to_owned() })
}

pub fn until_goal_objective(command: &str) -> String {
    format!("Keep going until {command} passes")
}

pub fn goal_round_label(rounds: u32, max_rounds: u32, has_check: bool) -> String {
    if has_check { format!("check {rounds} of {max_rounds}") } else { format!("round {rounds} of {max_rounds}") }
}

pub fn goal_loop_enabled() -> bool {
    true
}

pub fn goal_round_bucket(rounds: u32) -> &'static str {
    if rounds >= 50 {
        "50"
    } else if rounds >= 21 {
        "21-49"
    } else if rounds >= 11 {
        "11-20"
    } else if rounds >= 6 {
        "6-10"
    } else if rounds >= 2 {
        "2-5"
    } else {
        "1"
    }
}

pub fn goal_view(goal: &GoalRecordV1) -> GoalView {
    GoalView {
        id: goal.id.clone(),
        chat_id: goal.chat_id.clone(),
        objective: goal.objective.clone(),
        status: goal.status,
        rounds: goal.rounds,
        max_rounds: goal.max_rounds,
        stalls: goal.stalls,
        reason: goal.reason.clone(),
        cause: goal.cause,
        source: goal.source,
        set_at: goal.set_at,
        updated_at: goal.updated_at,
        revision: goal.revision,
        check: goal.check.clone(),
        window_wanted: if goal.window_wanted == Some(true) { Some(true) } else { None },
    }
}

fn nonneg_safe_int(value: Option<&Value>) -> Option<i64> {
    let v = value?;
    if let Some(n) = v.as_i64() {
        return (n >= 0).then_some(n);
    }
    if let Some(n) = v.as_u64() {
        return i64::try_from(n).ok();
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= 9_007_199_254_740_991.0
    {
        return Some(f as i64);
    }
    None
}

pub fn parse_goal_view(value: &Value) -> Option<GoalView> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?.to_owned();
    let chat_id = obj.get("chatId")?.as_str()?.to_owned();
    let objective = obj.get("objective")?.as_str()?.to_owned();
    let status = GoalStatus::parse(obj.get("status")?.as_str()?)?;
    let source = GoalSource::parse(obj.get("source")?.as_str()?)?;
    let rounds = u32::try_from(nonneg_safe_int(obj.get("rounds"))?).ok()?;
    let raw_max_rounds = u32::try_from(nonneg_safe_int(obj.get("maxRounds"))?).ok()?;
    let stalls = u32::try_from(nonneg_safe_int(obj.get("stalls"))?).ok()?;
    let set_at = nonneg_safe_int(obj.get("setAt"))?;
    let updated_at = nonneg_safe_int(obj.get("updatedAt"))?;
    let revision = u64::try_from(nonneg_safe_int(obj.get("revision"))?).ok()?;

    let reason = match obj.get("reason") {
        None => None,
        Some(v) => Some(v.as_str()?.to_owned()),
    };
    let cause = match obj.get("cause") {
        None => None,
        Some(v) => Some(GoalCause::parse(v.as_str()?)?),
    };
    let check = match obj.get("check") {
        None => None,
        Some(v) => {
            let cmd = v.as_object()?.get("command")?.as_str()?;
            Some(validate_goal_check(cmd)?)
        }
    };
    let cap = if check.is_some() { GOAL_CHECK_MAX_ROUNDS } else { GOAL_MAX_ROUNDS };
    let max_rounds = raw_max_rounds.clamp(1, cap);
    let window_wanted = if obj.get("windowWanted").and_then(Value::as_bool) == Some(true) { Some(true) } else { None };

    Some(GoalView {
        id,
        chat_id,
        objective,
        status,
        rounds,
        max_rounds,
        stalls,
        reason,
        cause,
        source,
        set_at,
        updated_at,
        revision,
        check,
        window_wanted,
    })
}

pub fn parse_goal_records(value: &Value) -> Vec<GoalRecordV1> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let mut by_chat: BTreeMap<String, GoalRecordV1> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for entry in arr {
        let Some(record) = parse_goal_record(entry) else {
            continue;
        };
        let keep = by_chat.get(&record.chat_id).is_none_or(|kept| record.updated_at >= kept.updated_at);
        if keep {
            if !by_chat.contains_key(&record.chat_id) {
                order.push(record.chat_id.clone());
            }
            by_chat.insert(record.chat_id.clone(), record);
        }
    }
    order.into_iter().filter_map(|chat_id| by_chat.remove(&chat_id)).collect()
}

fn parse_goal_record(entry: &Value) -> Option<GoalRecordV1> {
    let view = parse_goal_view(entry)?;
    let obj = entry.as_object()?;
    if nonneg_safe_int(obj.get("version"))? != GOAL_VERSION as i64 {
        return None;
    }
    let boot = obj.get("boot")?.as_str()?.to_owned();
    let unusable_reviews = u32::try_from(nonneg_safe_int(obj.get("unusableReviews"))?).ok()?;
    let last_continue_reason = obj.get("lastContinueReason").and_then(Value::as_str).map(str::to_owned);
    let waiting_since = nonneg_safe_int(obj.get("waitingSince"));

    Some(GoalRecordV1 {
        version: GOAL_VERSION,
        id: view.id,
        chat_id: view.chat_id,
        objective: view.objective,
        status: view.status,
        rounds: view.rounds,
        max_rounds: view.max_rounds,
        stalls: view.stalls,
        reason: view.reason,
        cause: view.cause,
        source: view.source,
        set_at: view.set_at,
        updated_at: view.updated_at,
        revision: view.revision,
        boot,
        check: view.check,
        last_continue_reason,
        unusable_reviews,
        waiting_since,
        window_wanted: view.window_wanted,
    })
}

pub fn parse_goal_proposal(value: &Value) -> Option<GoalProposalView> {
    let obj = value.as_object()?;
    let chat_id = obj.get("chatId")?.as_str()?;
    if chat_id.is_empty() {
        return None;
    }
    let objective = obj.get("objective")?.as_str()?;
    let proposed_at = nonneg_safe_int(obj.get("proposedAt"))?;
    let valid = validate_goal_proposal(objective).ok()?;
    if valid != objective {
        return None;
    }
    Some(GoalProposalView { chat_id: chat_id.to_owned(), objective: objective.to_owned(), proposed_at })
}
