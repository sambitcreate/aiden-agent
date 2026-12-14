//! Follow-through services: chat check-backs and pull request follows.
//!
//! Ports:
//! - `renderer/shared/agent-notices.ts` (notice formatting & data fencing)
//! - `renderer/shared/check-backs.ts` & `main/services/wake-up-time.ts`
//! - `main/services/follow-through/check-backs.ts` & `check-back-tool.ts`
//! - `main/services/follow-through/pull-request-follow.ts`
//! - `main/services/follow-through/pull-request-follow-github.ts`
//! - `main/services/follow-through/pull-request-follows.ts`

pub mod check_backs;
pub mod pull_request_follow;
pub mod pull_request_follow_github;
pub mod pull_request_follows;
pub mod wake_up_time;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FOLLOW_THROUGH_VERSION: u32 = 1;
pub const MAX_COMMENT_ONLY_FOLLOW_UPDATES: usize = 10;
pub const MAX_PULL_REQUEST_FOLLOWS_PER_CHAT: usize = 3;
pub const MAX_AGENT_NOTICE_TITLE_CHARS: usize = 80;
pub const MAX_AGENT_NOTICE_SUMMARY_CHARS: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentNoticeTone {
    Success,
    Failure,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNoticeV1 {
    pub version: u32,
    pub source: AgentNoticeSource,
    pub tone: AgentNoticeTone,
    pub title: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside: Option<bool>,
}

/// One display line (`noticeLine`): the shared port, `aiden_shared::follow_through::notice_line`.
#[must_use]
pub fn notice_line(value: &str, max_chars: usize) -> String {
    aiden_shared::follow_through::notice_line(value, max_chars)
}

fn shared_source(source: AgentNoticeSource) -> aiden_shared::follow_through::AgentNoticeSource {
    use aiden_shared::follow_through::AgentNoticeSource as S;
    match source {
        AgentNoticeSource::BackgroundJob => S::BackgroundJob,
        AgentNoticeSource::PullRequest => S::PullRequest,
        AgentNoticeSource::Check => S::Check,
        AgentNoticeSource::CheckBack => S::CheckBack,
        AgentNoticeSource::Schedule => S::Schedule,
        AgentNoticeSource::Goal => S::Goal,
        AgentNoticeSource::Chat => S::Chat,
        AgentNoticeSource::Subagent => S::Subagent,
    }
}

fn shared_tone(tone: AgentNoticeTone) -> aiden_shared::follow_through::AgentNoticeTone {
    use aiden_shared::follow_through::AgentNoticeTone as T;
    match tone {
        AgentNoticeTone::Success => T::Success,
        AgentNoticeTone::Failure => T::Failure,
        AgentNoticeTone::Info => T::Info,
    }
}

/// `agentNotice`: built by the shared port (`aiden_shared::follow_through::agent_notice`), kept in
/// this crate's notice type.
pub fn agent_notice(
    source: AgentNoticeSource,
    tone: AgentNoticeTone,
    title: &str,
    summary: &str,
    outside: bool,
) -> Result<AgentNoticeV1, String> {
    let notice =
        aiden_shared::follow_through::agent_notice(shared_source(source), shared_tone(tone), title, summary, outside)?;
    Ok(AgentNoticeV1 {
        version: notice.version,
        source,
        tone,
        title: notice.title,
        summary: notice.summary,
        outside: notice.outside,
    })
}

/// Fence untrusted text (command output, CI logs, GitHub comments) so the model reads it as data
/// (`fenceAsData`, the shared port).
#[must_use]
pub fn fence_as_data(label: &str, text: &str) -> String {
    aiden_shared::follow_through::fence_as_data(label, text)
}

/// Keep the end of long output: that is where errors usually are (`tailText`, the shared port).
#[must_use]
pub fn tail_text(text: &str, max_chars: usize) -> (String, bool) {
    let tail = aiden_shared::follow_through::tail_text(text, max_chars);
    (tail.text, tail.truncated)
}

/// Outcome of delivering an agent notice into a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentNoticeOutcome {
    Delivered,
    Queued,
    Recorded,
    Dropped { reason: String, gone: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullRequestFollowEndReason {
    Merged,
    Closed,
    Quiet,
    Failing,
    NoticeLimit,
    CommentLimit,
    Person,
    Agent,
    AccessChanged,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FollowStartedBy {
    Agent,
    Person,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestFollowState {
    Following,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestFollowView {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub started_at: i64,
    pub started_by: FollowStartedBy,
    pub state: PullRequestFollowState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub notices_sent: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_reason: Option<PullRequestFollowEndReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Parse a `CheckBackView` from JSON.
pub fn parse_check_back_view(value: &Value) -> Option<check_backs::CheckBackView> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    let fire_at = obj.get("fireAt")?.as_f64()?;
    let set_at = obj.get("setAt")?.as_f64()?;
    if !fire_at.is_finite() || !set_at.is_finite() {
        return None;
    }
    let note = obj.get("note")?.as_str()?.to_owned();
    Some(check_backs::CheckBackView { id: id.to_owned(), fire_at: fire_at as i64, note, set_at: set_at as i64 })
}
