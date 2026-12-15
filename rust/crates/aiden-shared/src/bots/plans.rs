//! Plan item views, progress and response parsing (`renderer/shared/bot-plans.ts`).

use aiden_json::{Object, Value};

use super::capabilities::is_path_safe_bot_capability_id;

/// `BOT_PROPOSE_PLAN_TOOL_NAME`.
pub const BOT_PROPOSE_PLAN_TOOL_NAME: &str = "propose_plan";
/// `BOT_PLAN_STEP_TOOL_NAME`.
pub const BOT_PLAN_STEP_TOOL_NAME: &str = "plan_step";
/// `BOT_PLAN_MAX_MS`.
pub const BOT_PLAN_MAX_MS: i64 = 3_600_000;
/// `BOT_PLAN_ENDED_SHOWN_MS`.
pub const BOT_PLAN_ENDED_SHOWN_MS: i64 = 1_800_000;
/// `BOT_LIMITS.idChars`.
pub const BOT_ID_CHARS: usize = 160;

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
    pub default_max: u32,
    /// `maxCeiling`.
    pub max_ceiling: u32,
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

/// `BotPlanItem` tool description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPlanTool {
    /// Model name.
    pub model_name: String,
    /// Server id.
    pub server_id: String,
    /// Remote name.
    pub remote_name: String,
    /// Live tool title.
    pub title: String,
}

/// `BotPlanItem["access"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanFileAccess {
    /// `"read"`.
    Read,
    /// `"write"`.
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

/// `BotPlanItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPlanItem {
    /// A connector grant.
    Connector {
        /// Item id.
        id: String,
        /// App display name.
        app: String,
        /// Action phrase.
        action: String,
        /// Tools covered.
        tools: Vec<BotPlanTool>,
        /// Count ceiling.
        max: u32,
    },
    /// A site grant.
    Site {
        /// Item id.
        id: String,
        /// Host.
        host: String,
        /// Count ceiling.
        max: u32,
    },
    /// A folder grant.
    Files {
        /// Item id.
        id: String,
        /// Folder path.
        path: String,
        /// Read or write.
        access: PlanFileAccess,
        /// Whether the folder is granted for this plan.
        grant: bool,
    },
    /// Commands in the Bot's own folder.
    Shell {
        /// Item id.
        id: String,
    },
    /// A rule coverage item.
    Rule {
        /// Item id.
        id: String,
        /// Rule id.
        rule_id: String,
        /// Rule fingerprint.
        rule_fingerprint: String,
        /// Rule label.
        label: String,
        /// Count ceiling.
        max: u32,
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
}

/// Host-built folder display provenance shown on a plan item view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPlanFileScope {
    /// Folder path.
    pub path: String,
    /// Read or write access.
    pub access: PlanFileAccess,
    /// Whether the folder is granted for this plan.
    pub grant: bool,
}

/// `BotPlanItemView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPlanItemView {
    /// Item id.
    pub id: String,
    /// One-line summary.
    pub line: String,
    /// Details shown under the line.
    pub details: Vec<String>,
    /// Used count for counted items.
    pub used: Option<u32>,
    /// Maximum count for counted items.
    pub max: Option<u32>,
    /// Host-built display provenance, only for `files` items.
    pub file_scope: Option<BotPlanFileScope>,
}

/// `botPlanItemView`.
pub fn bot_plan_item_view(item: &BotPlanItem, used: u32) -> BotPlanItemView {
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
            let suffix = if *grant { " for this plan" } else { "" };
            let detail = if *grant {
                let detail = if *access == PlanFileAccess::Write { "Read and change" } else { "Read only" };
                vec![path.clone(), format!("{detail} · allowed once, for this plan only")]
            } else {
                vec![path.clone()]
            };
            BotPlanItemView {
                id: id.clone(),
                line: format!("Files · {verb} {path}{suffix}"),
                details: detail,
                used: None,
                max: None,
                file_scope: Some(BotPlanFileScope { path: path.clone(), access: *access, grant: *grant }),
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

/// `BotPlanStepStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotPlanStepStatus {
    /// `"pending"`.
    Pending,
    /// `"done"`.
    Done,
    /// `"skipped"`.
    Skipped,
}

/// A plan step view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPlanStep {
    /// Step text.
    pub text: String,
    /// Step status.
    pub status: BotPlanStepStatus,
}

/// The progress shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPlanProgress {
    /// Steps done or skipped.
    pub done: usize,
    /// Total steps.
    pub total: usize,
}

/// `botPlanProgress`: counts done and skipped steps.
pub fn bot_plan_progress(steps: &[BotPlanStep]) -> BotPlanProgress {
    BotPlanProgress {
        done: steps
            .iter()
            .filter(|step| matches!(step.status, BotPlanStepStatus::Done | BotPlanStepStatus::Skipped))
            .count(),
        total: steps.len(),
    }
}

/// `BOT_PLAN_CHANNELS.respond`.
pub const BOT_PLAN_CHANNELS_RESPOND: &str = "bots:plans:respond";

/// `BotPlanDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotPlanDecision {
    /// `"approve"`.
    Approve,
    /// `"not_now"`.
    NotNow,
    /// `"stop"`.
    Stop,
}

impl BotPlanDecision {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::NotNow => "not_now",
            Self::Stop => "stop",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "approve" => Some(Self::Approve),
            "not_now" => Some(Self::NotNow),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

/// The parsed response (`{ botId, planId, decision }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPlanResponse {
    /// Bot id.
    pub bot_id: String,
    /// Plan id.
    pub plan_id: String,
    /// Decision.
    pub decision: BotPlanDecision,
}

impl BotPlanResponse {
    /// The TS JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("botId", Value::from(self.bot_id.as_str()));
        out.insert("planId", Value::from(self.plan_id.as_str()));
        out.insert("decision", Value::from(self.decision.as_str()));
        Value::Object(out)
    }
}

/// `parseBotPlanResponse`: refuses malformed decisions, identifiers and extra keys.
pub fn parse_bot_plan_response(value: &Value) -> Result<BotPlanResponse, String> {
    const INVALID: &str = "Invalid plan response.";
    let Some(v) = value.as_object() else { return Err(INVALID.to_owned()) };
    let mut keys: Vec<&str> = v.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != ["botId", "decision", "planId"] {
        return Err(INVALID.to_owned());
    }
    let bot_id = v.get("botId").and_then(|value| value.as_js_string()).filter(|value| !value.has_lone_surrogates());
    let Some(bot_id) = bot_id.filter(|value| is_path_safe_bot_capability_id(value.as_str(), BOT_ID_CHARS)) else {
        return Err(INVALID.to_owned());
    };
    let Some(plan_id) = v.get("planId").and_then(Value::as_str).filter(|plan_id| {
        (1..=64).contains(&plan_id.len()) && plan_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) else {
        return Err(INVALID.to_owned());
    };
    let Some(decision) = v.get("decision").and_then(Value::as_str).and_then(BotPlanDecision::parse) else {
        return Err(INVALID.to_owned());
    };
    Ok(BotPlanResponse { bot_id: bot_id.as_str().to_owned(), plan_id: plan_id.to_owned(), decision })
}
