//! Normalization of GitHub pull request payloads into bounded summaries.
//!
//! Port of `main/services/github/github-pull-request-parse.ts`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use url::Url;

use crate::chat_pull_requests::{
    ChatPullRequestChecksState, ChatPullRequestReviewDecision, ChatPullRequestState, canonical_github_pull_request_url,
    parse_github_pull_request_url,
};

const MAX_RENDERER_STRING_CHARS: usize = 2_048;
const MAX_CHECKS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitHubPullRequestCheckStatus {
    Success,
    ActionRequired,
    Failure,
    Cancelled,
    Skipped,
    Pending,
    Neutral,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubPullRequestCheck {
    pub name: String,
    pub status: GitHubPullRequestCheckStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubRepositoryRef {
    pub host: String,
    pub name_with_owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubPullRequestSummary {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ChatPullRequestState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_draft: Option<bool>,
    pub head_branch: String,
    pub base_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub review_decision: Option<ChatPullRequestReviewDecision>,
    pub mergeable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    pub checks: Vec<GitHubPullRequestCheck>,
    pub checks_state: Option<ChatPullRequestChecksState>,
}

pub fn bounded_string(value: Option<&Value>, max_length: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let mut out = String::with_capacity(raw.len());
    let mut prev_ctrl = false;
    for ch in raw.chars() {
        if ch.is_control() {
            if !prev_ctrl {
                out.push(' ');
                prev_ctrl = true;
            }
        } else {
            out.push(ch);
            prev_ctrl = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(max_length).collect())
}

pub fn safe_http_url(value: Option<&Value>) -> Option<String> {
    let candidate = bounded_string(value, MAX_RENDERER_STRING_CHARS)?;
    let url = Url::parse(&candidate).ok()?;
    if (url.scheme() != "https" && url.scheme() != "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(url.as_str().chars().take(MAX_RENDERER_STRING_CHARS).collect())
}

fn check_timestamp(value: Option<&Value>) -> i64 {
    let Some(s) = value.and_then(Value::as_str) else {
        return 0;
    };
    if s == "0001-01-01T00:00:00Z" {
        return 0;
    }
    OffsetDateTime::parse(s, &Rfc3339).map(|dt| (dt.unix_timestamp_nanos() / 1_000_000) as i64).unwrap_or(0)
}

pub fn normalize_github_check_status(node: &Value) -> GitHubPullRequestCheckStatus {
    if let Some(status) = bounded_string(node.get("status"), MAX_RENDERER_STRING_CHARS).map(|s| s.to_uppercase())
        && status != "COMPLETED"
    {
        return GitHubPullRequestCheckStatus::Pending;
    }
    let value = bounded_string(node.get("conclusion"), MAX_RENDERER_STRING_CHARS)
        .or_else(|| bounded_string(node.get("state"), MAX_RENDERER_STRING_CHARS))
        .map(|s| s.to_uppercase());
    match value.as_deref() {
        Some("SUCCESS") => GitHubPullRequestCheckStatus::Success,
        Some("ACTION_REQUIRED") => GitHubPullRequestCheckStatus::ActionRequired,
        Some("FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE") => GitHubPullRequestCheckStatus::Failure,
        Some("CANCELLED") => GitHubPullRequestCheckStatus::Cancelled,
        Some("SKIPPED") => GitHubPullRequestCheckStatus::Skipped,
        Some("PENDING" | "EXPECTED") => GitHubPullRequestCheckStatus::Pending,
        _ => GitHubPullRequestCheckStatus::Neutral,
    }
}

fn normalize_rollup_state(value: Option<&Value>) -> Option<ChatPullRequestChecksState> {
    match bounded_string(value, MAX_RENDERER_STRING_CHARS).map(|s| s.to_uppercase()).as_deref() {
        Some("FAILURE" | "ERROR") => Some(ChatPullRequestChecksState::Failing),
        Some("PENDING" | "EXPECTED") => Some(ChatPullRequestChecksState::Pending),
        Some("SUCCESS") => Some(ChatPullRequestChecksState::Passing),
        _ => None,
    }
}

fn worse_checks_state(
    left: Option<ChatPullRequestChecksState>,
    right: Option<ChatPullRequestChecksState>,
) -> Option<ChatPullRequestChecksState> {
    let rank = |s: Option<ChatPullRequestChecksState>| match s {
        Some(ChatPullRequestChecksState::Failing) => 3,
        Some(ChatPullRequestChecksState::Pending) => 2,
        Some(ChatPullRequestChecksState::Passing) => 1,
        None => 0,
    };
    if rank(left) >= rank(right) { left } else { right }
}

fn extract_raw_checks(value: Option<&Value>) -> Vec<&Value> {
    let Some(val) = value else {
        return Vec::new();
    };
    if let Some(nodes) = val.get("contexts").and_then(|c| c.get("nodes")).and_then(Value::as_array) {
        return nodes.iter().filter(|n| n.is_object()).collect();
    }
    if let Some(contexts) = val.get("contexts").and_then(Value::as_array) {
        return contexts.iter().filter(|n| n.is_object()).collect();
    }
    if let Some(nodes) = val.get("nodes").and_then(Value::as_array) {
        return nodes.iter().filter(|n| n.is_object()).collect();
    }
    if let Some(arr) = val.as_array() {
        return arr.iter().filter(|n| n.is_object()).collect();
    }
    Vec::new()
}

struct CheckEntry {
    check: GitHubPullRequestCheck,
    workflow: Option<String>,
    timestamp: i64,
}

fn should_replace_check(previous: Option<&CheckEntry>, next: &CheckEntry) -> bool {
    let Some(prev) = previous else {
        return true;
    };
    let is_unstarted_pending = |e: &CheckEntry| {
        e.timestamp == 0
            && matches!(
                e.check.status,
                GitHubPullRequestCheckStatus::Pending | GitHubPullRequestCheckStatus::ActionRequired
            )
    };
    if is_unstarted_pending(next) {
        return true;
    }
    if is_unstarted_pending(prev) {
        return false;
    }
    next.timestamp >= prev.timestamp
}

pub fn dedupe_github_checks(raw_checks: &[&Value]) -> Vec<GitHubPullRequestCheck> {
    let mut entries: IndexMap<String, CheckEntry> = IndexMap::new();
    for raw in raw_checks {
        let Some(name) = bounded_string(raw.get("name"), MAX_RENDERER_STRING_CHARS)
            .or_else(|| bounded_string(raw.get("context"), MAX_RENDERER_STRING_CHARS))
        else {
            continue;
        };
        let workflow = bounded_string(raw.get("workflowName"), MAX_RENDERER_STRING_CHARS);
        let key = format!("{}\0{name}", workflow.as_deref().unwrap_or(""));
        let timestamp = check_timestamp(raw.get("completedAt")).max(check_timestamp(raw.get("startedAt")));
        let url = safe_http_url(raw.get("detailsUrl")).or_else(|| safe_http_url(raw.get("targetUrl")));
        let description = bounded_string(raw.get("description"), MAX_RENDERER_STRING_CHARS);
        let check = GitHubPullRequestCheck { name, status: normalize_github_check_status(raw), description, url };
        let next = CheckEntry { check, workflow, timestamp };
        if should_replace_check(entries.get(&key), &next) {
            entries.insert(key, next);
        }
    }

    let mut name_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for entry in entries.values() {
        *name_counts.entry(entry.check.name.clone()).or_insert(0) += 1;
    }

    entries
        .into_values()
        .map(|mut e| {
            if let Some(wf) = &e.workflow
                && name_counts.get(&e.check.name).copied().unwrap_or(0) > 1
            {
                e.check.name = format!("{wf} / {}", e.check.name);
            }
            e.check
        })
        .collect()
}

pub fn rollup_github_checks_state(checks: &[GitHubPullRequestCheck]) -> Option<ChatPullRequestChecksState> {
    if checks
        .iter()
        .any(|c| matches!(c.status, GitHubPullRequestCheckStatus::Failure | GitHubPullRequestCheckStatus::Cancelled))
    {
        return Some(ChatPullRequestChecksState::Failing);
    }
    if checks.iter().any(|c| {
        matches!(c.status, GitHubPullRequestCheckStatus::Pending | GitHubPullRequestCheckStatus::ActionRequired)
    }) {
        return Some(ChatPullRequestChecksState::Pending);
    }
    if checks.iter().any(|c| c.status == GitHubPullRequestCheckStatus::Success) {
        return Some(ChatPullRequestChecksState::Passing);
    }
    None
}

fn normalize_review_decision(value: Option<&Value>) -> Option<ChatPullRequestReviewDecision> {
    match bounded_string(value, MAX_RENDERER_STRING_CHARS).map(|s| s.to_uppercase()).as_deref() {
        Some("APPROVED") => Some(ChatPullRequestReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ChatPullRequestReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ChatPullRequestReviewDecision::ReviewRequired),
        _ => None,
    }
}

fn normalize_mergeable(value: Option<&Value>) -> Option<bool> {
    match bounded_string(value, MAX_RENDERER_STRING_CHARS).map(|s| s.to_uppercase()).as_deref() {
        Some("MERGEABLE") => Some(true),
        Some("CONFLICTING") => Some(false),
        _ => None,
    }
}

pub fn parse_raw_pull_request(parsed: &Value) -> Result<GitHubPullRequestSummary, String> {
    let Some(obj) = parsed.as_object() else {
        return Err("GitHub returned an invalid pull request response.".into());
    };
    let number = obj.get("number").and_then(Value::as_u64).unwrap_or(0);
    let title = bounded_string(obj.get("title"), MAX_RENDERER_STRING_CHARS);
    let url = safe_http_url(obj.get("url"));
    let state_value = bounded_string(obj.get("state"), MAX_RENDERER_STRING_CHARS).map(|s| s.to_uppercase());
    let head_branch = bounded_string(obj.get("headRefName"), MAX_RENDERER_STRING_CHARS);
    let base_branch = bounded_string(obj.get("baseRefName"), MAX_RENDERER_STRING_CHARS);
    let (Some(title), Some(url), Some(head_branch), Some(base_branch)) = (title, url, head_branch, base_branch) else {
        return Err("GitHub returned an incomplete pull request response.".into());
    };
    if number == 0 {
        return Err("GitHub returned an incomplete pull request response.".into());
    }
    let state = match state_value.as_deref() {
        Some("MERGED") => ChatPullRequestState::Merged,
        Some("CLOSED") => ChatPullRequestState::Closed,
        _ => ChatPullRequestState::Open,
    };
    let rollup = obj.get("statusCheckRollup");
    let all_checks = dedupe_github_checks(&extract_raw_checks(rollup));
    let has_next_page = rollup
        .and_then(|r| r.get("contexts"))
        .and_then(|c| c.get("pageInfo"))
        .and_then(|p| p.get("hasNextPage"))
        .and_then(Value::as_bool)
        == Some(true);
    let from_nodes = rollup_github_checks_state(&all_checks);
    let from_rollup = normalize_rollup_state(rollup.and_then(|r| r.get("state")));
    let checks_state =
        if has_next_page || from_rollup.is_some() { worse_checks_state(from_nodes, from_rollup) } else { from_nodes };
    let head_sha = bounded_string(obj.get("headRefOid"), 64).map(|s| s.to_lowercase());
    let author = obj.get("author").and_then(|a| bounded_string(a.get("login"), 128));
    let updated_at = check_timestamp(obj.get("updatedAt"));
    Ok(GitHubPullRequestSummary {
        number,
        title,
        url,
        state,
        is_draft: (obj.get("isDraft").and_then(Value::as_bool) == Some(true)).then_some(true),
        head_branch,
        base_branch,
        head_sha,
        author,
        review_decision: normalize_review_decision(obj.get("reviewDecision")),
        mergeable: normalize_mergeable(obj.get("mergeable")),
        updated_at: (updated_at > 0).then_some(updated_at),
        checks: all_checks.into_iter().take(MAX_CHECKS).collect(),
        checks_state,
    })
}

pub fn parse_github_pull_request(raw_json: &str) -> Result<GitHubPullRequestSummary, String> {
    let val: Value = serde_json::from_str(raw_json).map_err(|e| e.to_string())?;
    parse_raw_pull_request(&val)
}

pub fn parse_github_pull_request_list(raw_json: &str) -> Result<Vec<GitHubPullRequestSummary>, String> {
    let val: Value = serde_json::from_str(raw_json).map_err(|e| e.to_string())?;
    let Some(arr) = val.as_array() else {
        return Err("GitHub returned an invalid pull request list response.".into());
    };
    arr.iter().map(parse_raw_pull_request).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestIdentity {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
}

pub fn pull_request_identity_from_summary(summary: &GitHubPullRequestSummary) -> Option<PullRequestIdentity> {
    let pr_ref = parse_github_pull_request_url(&summary.url)?;
    if pr_ref.number != summary.number {
        return None;
    }
    let url = canonical_github_pull_request_url(&pr_ref);
    Some(PullRequestIdentity { host: pr_ref.host, repository: pr_ref.repository, number: pr_ref.number, url })
}
