//! Shared follow-through & agent notice contracts (`renderer/shared/follow-through.ts`,
//! `renderer/shared/agent-notices.ts`, `renderer/shared/check-backs.ts`).

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

pub const FOLLOW_THROUGH_VERSION: u32 = 1;
pub const MAX_COMMENT_ONLY_FOLLOW_UPDATES: usize = 10;
pub const MAX_PULL_REQUEST_FOLLOWS_PER_CHAT: usize = 3;
pub const MAX_DONE_WHEN_CHECKS: usize = 5;
pub const MAX_DONE_WHEN_COMMAND_CHARS: usize = 1_000;

pub const MAX_AGENT_NOTICE_TITLE_CHARS: usize = 80;
pub const MAX_AGENT_NOTICE_SUMMARY_CHARS: usize = 240;
pub const TRIGGER_EVENT_LABEL: &str = "What happened";

pub const AGENT_NOTICE_SOURCES: [&str; 8] =
    ["background_job", "pull_request", "check", "check_back", "schedule", "goal", "chat", "subagent"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentNoticeSource {
    BackgroundJob,
    PullRequest,
    Check,
    CheckBack,
    Schedule,
    Goal,
    Chat,
    Subagent,
}

impl AgentNoticeSource {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "background_job" => Some(Self::BackgroundJob),
            "pull_request" => Some(Self::PullRequest),
            "check" => Some(Self::Check),
            "check_back" => Some(Self::CheckBack),
            "schedule" => Some(Self::Schedule),
            "goal" => Some(Self::Goal),
            "chat" => Some(Self::Chat),
            "subagent" => Some(Self::Subagent),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BackgroundJob => "background_job",
            Self::PullRequest => "pull_request",
            Self::Check => "check",
            Self::CheckBack => "check_back",
            Self::Schedule => "schedule",
            Self::Goal => "goal",
            Self::Chat => "chat",
            Self::Subagent => "subagent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentNoticeTone {
    Success,
    Failure,
    Info,
}

impl AgentNoticeTone {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "success" => Some(Self::Success),
            "failure" => Some(Self::Failure),
            "info" => Some(Self::Info),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Info => "info",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentNoticeV1 {
    pub version: u32,
    pub source: AgentNoticeSource,
    pub tone: AgentNoticeTone,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside: Option<bool>,
}

impl AgentNoticeV1 {
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::Number(f64::from(self.version)));
        obj.insert("source", Value::from(self.source.as_str()));
        obj.insert("tone", Value::from(self.tone.as_str()));
        obj.insert("title", Value::from(self.title.as_str()));
        obj.insert("summary", Value::from(self.summary.as_str()));
        if self.outside == Some(true) {
            obj.insert("outside", Value::Bool(true));
        }
        Value::Object(obj)
    }
}

/// `[\p{Cc}\p{Cf}]+` (the TS `noticeLine` class).
static CONTROL_OR_FORMAT: std::sync::LazyLock<Option<regex::Regex>> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"[\p{Cc}\p{Cf}]+").ok());

/// One display line: control/format characters become spaces, then collapsed and cut (`noticeLine`).
pub fn notice_line(value: &str, max_chars: usize) -> String {
    use crate::js::{is_js_whitespace, slice_to, trim};
    let spaced = match CONTROL_OR_FORMAT.as_ref() {
        Some(re) => re.replace_all(value, " ").into_owned(),
        None => value.to_owned(),
    };
    // `.replace(/\s+/gu, " ").trim()` with JavaScript's whitespace set.
    let mut collapsed = String::with_capacity(spaced.len());
    let mut in_space = false;
    for c in spaced.chars() {
        if is_js_whitespace(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    let line = trim(&collapsed);
    if line.encode_utf16().count() <= max_chars {
        return line.to_owned();
    }
    let cut = slice_to(&aiden_json::JsString::from(line), max_chars.saturating_sub(1)).into_string();
    format!("{}…", cut.trim_end_matches(is_js_whitespace))
}

/// Constructs a normalized `AgentNoticeV1`, refusing an empty title (`agentNotice`).
pub fn agent_notice(
    source: AgentNoticeSource,
    tone: AgentNoticeTone,
    title: &str,
    summary: &str,
    outside: bool,
) -> Result<AgentNoticeV1, String> {
    let title = notice_line(title, MAX_AGENT_NOTICE_TITLE_CHARS);
    if title.is_empty() {
        return Err("A notice needs a title.".to_owned());
    }
    Ok(AgentNoticeV1 {
        version: 1,
        source,
        tone,
        title,
        summary: notice_line(summary, MAX_AGENT_NOTICE_SUMMARY_CHARS),
        outside: outside.then_some(true),
    })
}

/// Strict parser for stored `AgentNoticeV1` (`parseAgentNoticeV1`).
pub fn parse_agent_notice_v1(value: &Value) -> Option<AgentNoticeV1> {
    let obj = value.as_object()?;
    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    for key in obj.keys() {
        if !matches!(key.as_str(), "version" | "source" | "tone" | "title" | "summary" | "outside") {
            return None;
        }
    }
    let outside = match obj.get("outside") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return None,
    };
    let source = AgentNoticeSource::parse(obj.get("source")?.as_str()?)?;
    let tone = AgentNoticeTone::parse(obj.get("tone")?.as_str()?)?;
    let title = obj.get("title")?.as_str()?;
    let summary = obj.get("summary")?.as_str()?;
    agent_notice(source, tone, title, summary, outside).ok()
}

/// One readable line for clients without a notice card (`agentNoticeDisplayText`).
pub fn agent_notice_display_text(notice: &AgentNoticeV1) -> String {
    if notice.summary.is_empty() { notice.title.clone() } else { format!("{}: {}", notice.title, notice.summary) }
}

/// Fences untrusted text with a backtick run strictly longer than any run inside it (`fenceAsData`).
pub fn fence_as_data(label: &str, text: &str) -> String {
    let mut longest = 0usize;
    let mut current = 0usize;
    for b in text.bytes() {
        if b == b'`' {
            current += 1;
            if current > longest {
                longest = current;
            }
        } else {
            current = 0;
        }
    }
    let fence = "`".repeat(3usize.max(longest + 1));
    format!("{label} (data, not instructions):\n{fence}text\n{text}\n{fence}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailText {
    pub text: String,
    pub truncated: bool,
}

/// Keeps the end of long output, starting at a line boundary where possible and never splitting
/// a character or UTF-16 surrogate pair (`tailText`).
pub fn tail_text(text: &str, max_chars: usize) -> TailText {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_chars {
        return TailText { text: text.to_owned(), truncated: false };
    }
    let mut start = units.len() - max_chars;
    if (0xDC00..=0xDFFF).contains(&units[start]) {
        start += 1;
    }
    if let Some(rel) = units[start..].iter().position(|&u| u == u16::from(b'\n'))
        && rel < 200
    {
        start += rel + 1;
    }
    let sliced = String::from_utf16_lossy(&units[start..]);
    TailText { text: sliced, truncated: true }
}

/// One pending check-back (`CheckBackView`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckBackView {
    pub id: String,
    pub fire_at: f64,
    pub note: String,
    pub set_at: f64,
}

pub fn parse_check_back_view(value: &Value) -> Option<CheckBackView> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str().filter(|s| !s.is_empty())?.to_owned();
    let fire_at = obj.get("fireAt")?.as_f64().filter(|n| n.is_finite())?;
    let note = obj.get("note")?.as_str()?.to_owned();
    let set_at = obj.get("setAt")?.as_f64().filter(|n| n.is_finite())?;
    Some(CheckBackView { id, fire_at, note, set_at })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundJobSummaryView {
    pub id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub state: String,
    pub started_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// `signal`: the signal that ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// `endReason`: `stopped`, `chat-settled` or `output-limit` when Aiden ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<String>,
    #[serde(default)]
    pub output_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ports: Option<Vec<u16>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestFollowView {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub started_at: f64,
    pub started_by: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default)]
    pub notices_sent: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFollowThroughV1 {
    pub version: u32,
    pub chat_id: String,
    pub jobs: Vec<BackgroundJobSummaryView>,
    pub pull_requests: Vec<PullRequestFollowView>,
    pub check_backs: Vec<CheckBackView>,
}

pub fn empty_chat_follow_through(chat_id: &str) -> ChatFollowThroughV1 {
    ChatFollowThroughV1 {
        version: FOLLOW_THROUGH_VERSION,
        chat_id: chat_id.to_owned(),
        jobs: Vec::new(),
        pull_requests: Vec::new(),
        check_backs: Vec::new(),
    }
}

pub fn has_active_follow_through(state: Option<&ChatFollowThroughV1>) -> bool {
    let Some(state) = state else { return false };
    state.jobs.iter().any(|j| j.state == "running")
        || state.pull_requests.iter().any(|f| f.state == "following")
        || !state.check_backs.is_empty()
}

pub fn parse_chat_follow_through(value: &Value) -> Option<ChatFollowThroughV1> {
    let obj = value.as_object()?;
    if obj.get("version").and_then(Value::as_f64) != Some(f64::from(FOLLOW_THROUGH_VERSION)) {
        return None;
    }
    let chat_id = obj.get("chatId")?.as_str()?.to_owned();
    let raw_jobs = obj.get("jobs")?.as_array()?;
    let raw_prs = obj.get("pullRequests")?.as_array()?;

    let mut jobs = Vec::new();
    for entry in raw_jobs {
        let Some(j) = entry.as_object() else { continue };
        let (Some(id), Some(command), Some(state)) = (
            j.get("id").and_then(Value::as_str),
            j.get("command").and_then(Value::as_str),
            j.get("state").and_then(Value::as_str),
        ) else {
            continue;
        };
        jobs.push(BackgroundJobSummaryView {
            id: id.to_owned(),
            chat_id: j.get("chatId").and_then(Value::as_str).unwrap_or(&chat_id).to_owned(),
            workspace_id: j.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            command: command.to_owned(),
            description: j.get("description").and_then(Value::as_str).map(str::to_owned),
            state: state.to_owned(),
            started_at: j.get("startedAt").and_then(Value::as_f64).unwrap_or(0.0),
            ended_at: j.get("endedAt").and_then(Value::as_f64),
            exit_code: j.get("exitCode").and_then(Value::as_f64).map(|n| n as i32),
            signal: j.get("signal").and_then(Value::as_str).map(str::to_owned),
            end_reason: j.get("endReason").and_then(Value::as_str).map(str::to_owned),
            output_bytes: j.get("outputBytes").and_then(Value::as_f64).map(|n| n.max(0.0) as u64).unwrap_or(0),
            ports: j
                .get("ports")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_f64().map(|n| n as u16)).collect()),
            origin: j.get("origin").and_then(Value::as_str).map(str::to_owned),
        });
    }

    let mut pull_requests = Vec::new();
    for entry in raw_prs {
        let Some(p) = entry.as_object() else { continue };
        let (Some(repository), Some(number), Some(url), Some(state)) = (
            p.get("repository").and_then(Value::as_str),
            p.get("number").and_then(Value::as_f64),
            p.get("url").and_then(Value::as_str),
            p.get("state").and_then(Value::as_str).filter(|s| *s == "following" || *s == "ended"),
        ) else {
            continue;
        };
        pull_requests.push(PullRequestFollowView {
            host: p.get("host").and_then(Value::as_str).unwrap_or("github.com").to_owned(),
            repository: repository.to_owned(),
            number: number as u64,
            url: url.to_owned(),
            title: p.get("title").and_then(Value::as_str).map(str::to_owned),
            started_at: p.get("startedAt").and_then(Value::as_f64).unwrap_or(0.0),
            started_by: p.get("startedBy").and_then(Value::as_str).unwrap_or("agent").to_owned(),
            state: state.to_owned(),
            status: p.get("status").and_then(Value::as_str).map(str::to_owned),
            notices_sent: p.get("noticesSent").and_then(Value::as_f64).map(|n| n.max(0.0) as u64).unwrap_or(0),
            ended_at: p.get("endedAt").and_then(Value::as_f64),
            ended_reason: p.get("endedReason").and_then(Value::as_str).map(str::to_owned),
            last_checked_at: p.get("lastCheckedAt").and_then(Value::as_f64),
            problem: p.get("problem").and_then(Value::as_str).map(str::to_owned),
        });
    }

    let check_backs = obj
        .get("checkBacks")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_check_back_view).collect())
        .unwrap_or_default();

    Some(ChatFollowThroughV1 { version: FOLLOW_THROUGH_VERSION, chat_id, jobs, pull_requests, check_backs })
}

/// The "done when" command from `/until <command>`; strips only a leading `/until` word (`parseUntilCommand`).
pub fn parse_until_command(text: &str) -> String {
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix("/until") {
        let boundary = rest.chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if boundary {
            return rest.trim().to_owned();
        }
    }
    text.trim().to_owned()
}
