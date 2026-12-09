//! Goal reviewer verdict parser (`main/services/goal/goal-verdict.ts`).

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::GOAL_REASON_MAX_CHARS;

pub const GOAL_VERDICTS: [&str; 5] = ["done", "blocked", "paused", "wait", "continue"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoalVerdictKind {
    Done,
    Blocked,
    Paused,
    Wait,
    Continue,
}

impl GoalVerdictKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Paused => "paused",
            Self::Wait => "wait",
            Self::Continue => "continue",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "paused" => Some(Self::Paused),
            "wait" => Some(Self::Wait),
            "continue" => Some(Self::Continue),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalVerdict {
    pub verdict: GoalVerdictKind,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalVerdictOptions {
    pub allow_wait: bool,
}

static FENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```[a-zA-Z]*[^\S\n]*\n(.*?)```").unwrap_or_else(|_| unreachable!()));

pub fn parse_goal_verdict(text: &str, options: GoalVerdictOptions) -> Option<GoalVerdict> {
    for candidate in verdict_candidates(text) {
        let Ok(value) = serde_json::from_str::<Value>(&candidate) else {
            continue;
        };
        if let Some(verdict) = read_verdict(&value, options) {
            return Some(verdict);
        }
    }
    None
}

fn read_verdict(value: &Value, options: GoalVerdictOptions) -> Option<GoalVerdict> {
    let obj = value.as_object()?;
    let verdict_raw = obj.get("verdict")?.as_str()?.trim().to_ascii_lowercase();
    let verdict = GoalVerdictKind::parse(&verdict_raw)?;
    if verdict == GoalVerdictKind::Wait && !options.allow_wait {
        return None;
    }
    let raw_reason = obj.get("reason")?.as_str()?;
    let reason = clean_reason(raw_reason);
    if reason.is_empty() {
        return None;
    }
    Some(GoalVerdict { verdict, reason })
}

fn clean_reason(value: &str) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > GOAL_REASON_MAX_CHARS {
        let mut s: String = chars[..GOAL_REASON_MAX_CHARS - 1].iter().collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}

fn verdict_candidates(text: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    for caps in FENCE_RE.captures_iter(text) {
        if let Some(m) = caps.get(1) {
            candidates.push(m.as_str().trim().to_owned());
        }
    }
    if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}'))
        && end > start
    {
        candidates.push(text[start..=end].to_owned());
    }
    candidates
}
