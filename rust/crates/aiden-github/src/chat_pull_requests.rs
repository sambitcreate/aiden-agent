//! Chat <-> pull request relationship contract: canonical identity parsing and
//! record normalization bounds.
//!
//! Port of `renderer/shared/chat-pull-requests.ts`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

pub const CHAT_PULL_REQUEST_SCHEMA_VERSION: u32 = 1;
pub const MAX_CHAT_PULL_REQUEST_LINKS: usize = 64;
pub const MAX_CHAT_PULL_REQUEST_STRING_CHARS: usize = 2_048;
pub const MAX_CHAT_PULL_REQUEST_BRANCH_CHARS: usize = 256;
pub const MAX_CHAT_PULL_REQUEST_TITLE_CHARS: usize = 512;
pub const MAX_CHAT_PULL_REQUEST_HOST_CHARS: usize = 253;
pub const MAX_CHAT_PULL_REQUEST_REPOSITORY_CHARS: usize = 200;
pub const MAX_SIDEBAR_PULL_REQUEST_CHATS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatPullRequestSource {
    Created,
    Manual,
    BranchDiscovered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatPullRequestState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatPullRequestChecksState {
    Passing,
    Failing,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatPullRequestReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatPullRequestCurrentReason {
    WorkspaceBranch,
    Created,
    RecentOpen,
    RecentLinked,
    Discovered,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatPullRequestAvailability {
    Ready,
    NotRepo,
    MissingTool,
    Unauthenticated,
    NoPullRequest,
    NotGithub,
    Unsupported,
    RateLimited,
    Error,
}

/// Canonical identity of a linked pull request: `(host, repository, number)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestRef {
    pub host: String,
    pub repository: String,
    pub number: u64,
}

/// Cached display state. GitHub remains authoritative; tolerate staleness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestSnapshot {
    pub title: String,
    pub state: ChatPullRequestState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_draft: Option<bool>,
    pub head_branch: String,
    pub base_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<Option<ChatPullRequestReviewDecision>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<Option<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks_state: Option<Option<ChatPullRequestChecksState>>,
    pub synced_at: i64,
}

/// Durable chat <-> pull request relationship record. Never carries credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestLink {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub source: ChatPullRequestSource,
    pub linked_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<ChatPullRequestSnapshot>,
}

impl ChatPullRequestLink {
    pub fn pr_ref(&self) -> ChatPullRequestRef {
        ChatPullRequestRef { host: self.host.clone(), repository: self.repository.clone(), number: self.number }
    }
}

/// Renderer-facing view of a pull request attached to a chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestView {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub linked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ChatPullRequestSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<ChatPullRequestState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_draft: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<Option<ChatPullRequestReviewDecision>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<Option<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks_state: Option<Option<ChatPullRequestChecksState>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced_at: Option<i64>,
}

impl ChatPullRequestView {
    pub fn pr_ref(&self) -> ChatPullRequestRef {
        ChatPullRequestRef { host: self.host.clone(), repository: self.repository.clone(), number: self.number }
    }

    pub fn from_link(link: &ChatPullRequestLink) -> Self {
        let snap = link.snapshot.as_ref();
        Self {
            host: link.host.clone(),
            repository: link.repository.clone(),
            number: link.number,
            url: link.url.clone(),
            linked: true,
            source: Some(link.source),
            linked_at: Some(link.linked_at),
            title: snap.map(|s| s.title.clone()),
            state: snap.map(|s| s.state),
            is_draft: snap.and_then(|s| s.is_draft),
            head_branch: snap.map(|s| s.head_branch.clone()),
            base_branch: snap.map(|s| s.base_branch.clone()),
            head_sha: snap.and_then(|s| s.head_sha.clone()),
            author: snap.and_then(|s| s.author.clone()),
            review_decision: snap.and_then(|s| s.review_decision),
            mergeable: snap.and_then(|s| s.mergeable),
            checks_state: snap.and_then(|s| s.checks_state),
            synced_at: snap.map(|s| s.synced_at),
        }
    }
}

/// Persisted intent for PR creation while its remote outcome is unknown.
/// Has no `number` — the PR's number does not exist until GitHub creates it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestCreateIntent {
    pub operation_id: String,
    pub host: String,
    pub repository: String,
    pub head_branch: String,
    pub base_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_head_sha: Option<String>,
    pub title: String,
    pub requested_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestCreateCandidate {
    #[serde(rename = "ref")]
    pub pr_ref: ChatPullRequestRef,
    pub url: String,
    pub title: String,
    pub state: ChatPullRequestState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestPendingCreate {
    pub intent: ChatPullRequestCreateIntent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<ChatPullRequestCreateCandidate>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSidebarPullRequests {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<ChatPullRequestView>,
    pub dismissed: Vec<String>,
}

fn bounded_text_str(value: &str, max_length: usize) -> Option<String> {
    let mut cleaned = String::with_capacity(value.len());
    let mut prev_ctrl = false;
    for ch in value.chars() {
        if ch.is_control() {
            if !prev_ctrl {
                cleaned.push(' ');
                prev_ctrl = true;
            }
        } else {
            cleaned.push(ch);
            prev_ctrl = false;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(max_length).collect())
}

fn bounded_text_val(value: Option<&Value>, max_length: usize) -> Option<String> {
    value.and_then(Value::as_str).and_then(|s| bounded_text_str(s, max_length))
}

fn is_valid_owner(owner: &str) -> bool {
    let bytes = owner.as_bytes();
    if bytes.is_empty() || bytes.len() > 39 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_valid_repo(repo: &str) -> bool {
    let bytes = repo.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 {
        return false;
    }
    bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-'))
}

fn is_valid_hostname(host: &str) -> bool {
    let bytes = host.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_CHAT_PULL_REQUEST_HOST_CHARS {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes.iter().all(|b| is_alnum(*b) || *b == b'.' || *b == b'-')
}

fn is_valid_branch(branch: &str) -> bool {
    if branch.is_empty() || branch.len() > MAX_CHAT_PULL_REQUEST_BRANCH_CHARS {
        return false;
    }
    !branch.chars().any(|c| c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | ']' | '\\'))
}

fn is_valid_operation_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Lowercase and normalize a GitHub `owner/repo` identity, dropping `.git`.
pub fn normalize_github_repository_identity(value: &str) -> Option<String> {
    let text = bounded_text_str(value, MAX_CHAT_PULL_REQUEST_REPOSITORY_CHARS)?;
    let mut lowered = text.to_lowercase();
    if let Some(stripped) = lowered.strip_suffix(".git") {
        lowered = stripped.to_owned();
    }
    while lowered.ends_with('/') {
        lowered.pop();
    }
    let slash = lowered.find('/')?;
    if slash == 0 || lowered.rfind('/') != Some(slash) {
        return None;
    }
    let owner = &lowered[..slash];
    let repo = &lowered[slash + 1..];
    if !is_valid_owner(owner) || !is_valid_repo(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

pub fn normalize_github_host(value: &str) -> Option<String> {
    let text = bounded_text_str(value, MAX_CHAT_PULL_REQUEST_HOST_CHARS)?;
    let lowered = text.to_lowercase();
    is_valid_hostname(&lowered).then_some(lowered)
}

pub fn normalize_github_pull_request_number(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return (n > 0 && n < (1u64 << 53)).then_some(n);
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f >= 1.0
        && f <= ((1u64 << 53) - 1) as f64
    {
        return Some(f as u64);
    }
    None
}

fn normalize_branch(value: Option<&Value>) -> Option<String> {
    let text = bounded_text_val(value, MAX_CHAT_PULL_REQUEST_BRANCH_CHARS)?;
    is_valid_branch(&text).then_some(text)
}

pub fn normalize_sha(value: &str) -> Option<String> {
    let len = value.len();
    if !(4..=64).contains(&len) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(value.to_lowercase())
}

/// Supplied expectations must never degrade to branch-only matching.
pub fn parse_expected_head_sha(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(val) = value else {
        return Ok(None);
    };
    let sha = val.as_str().and_then(normalize_sha);
    sha.map(Some).ok_or_else(|| "expectedHeadSha must be a hexadecimal commit SHA.".to_owned())
}

/// Validate and canonicalize a pull request URL to `https://host/owner/repo/pull/N`.
pub fn parse_github_pull_request_url(value: &str) -> Option<ChatPullRequestRef> {
    let text = bounded_text_str(value, MAX_CHAT_PULL_REQUEST_STRING_CHARS)?;
    let url = Url::parse(&text).ok()?;
    if (url.scheme() != "https" && url.scheme() != "http") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = normalize_github_host(url.host_str()?)?;
    let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() != 4 {
        return None;
    }
    let [owner, repo, marker, raw_number] = [segments[0], segments[1], segments[2], segments[3]];
    if marker != "pull" && marker != "pulls" {
        return None;
    }
    if raw_number.is_empty() || raw_number.len() > 9 || !raw_number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u64 = raw_number.parse().ok()?;
    if number == 0 {
        return None;
    }
    let repository = normalize_github_repository_identity(&format!("{owner}/{repo}"))?;
    Some(ChatPullRequestRef { host, repository, number })
}

pub fn canonical_github_pull_request_url(pr_ref: &ChatPullRequestRef) -> String {
    format!("https://{}/{}/pull/{}", pr_ref.host, pr_ref.repository, pr_ref.number)
}

pub fn pull_request_ref_key(pr_ref: &ChatPullRequestRef) -> String {
    format!("{}/{}#{}", pr_ref.host, pr_ref.repository, pr_ref.number)
}

pub fn same_pull_request_ref(a: &ChatPullRequestRef, b: &ChatPullRequestRef) -> bool {
    pull_request_ref_key(a) == pull_request_ref_key(b)
}

pub fn normalize_pull_request_ref(value: &Value) -> Option<ChatPullRequestRef> {
    let obj = value.as_object()?;
    let host = obj.get("host").and_then(Value::as_str).and_then(normalize_github_host)?;
    let repository = obj.get("repository").and_then(Value::as_str).and_then(normalize_github_repository_identity)?;
    let number = obj.get("number").and_then(normalize_github_pull_request_number)?;
    Some(ChatPullRequestRef { host, repository, number })
}

pub fn normalize_chat_pull_request_source(value: Option<&Value>) -> ChatPullRequestSource {
    match value.and_then(Value::as_str) {
        Some("created") => ChatPullRequestSource::Created,
        Some("branch-discovered") => ChatPullRequestSource::BranchDiscovered,
        _ => ChatPullRequestSource::Manual,
    }
}

fn positive_timestamp(value: Option<&Value>) -> Option<i64> {
    let val = value?;
    if let Some(n) = val.as_i64() {
        return (n > 0).then_some(n);
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f > 0.0
    {
        return Some(f.floor() as i64);
    }
    None
}

pub fn normalize_chat_pull_request_snapshot(value: &Value) -> Option<ChatPullRequestSnapshot> {
    let obj = value.as_object()?;
    let title = bounded_text_val(obj.get("title"), MAX_CHAT_PULL_REQUEST_TITLE_CHARS)?;
    let head_branch = normalize_branch(obj.get("headBranch"))?;
    let base_branch = normalize_branch(obj.get("baseBranch"))?;
    let synced_at = positive_timestamp(obj.get("syncedAt"))?;
    let state = match obj.get("state").and_then(Value::as_str) {
        Some("merged") => ChatPullRequestState::Merged,
        Some("closed") => ChatPullRequestState::Closed,
        _ => ChatPullRequestState::Open,
    };
    let checks_state = match obj.get("checksState") {
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => match s.as_str() {
            "passing" => Some(Some(ChatPullRequestChecksState::Passing)),
            "failing" => Some(Some(ChatPullRequestChecksState::Failing)),
            "pending" => Some(Some(ChatPullRequestChecksState::Pending)),
            _ => None,
        },
        _ => None,
    };
    let review_decision = match obj.get("reviewDecision") {
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => match s.as_str() {
            "approved" => Some(Some(ChatPullRequestReviewDecision::Approved)),
            "changes-requested" => Some(Some(ChatPullRequestReviewDecision::ChangesRequested)),
            "review-required" => Some(Some(ChatPullRequestReviewDecision::ReviewRequired)),
            _ => None,
        },
        _ => None,
    };
    let mergeable = match obj.get("mergeable") {
        Some(Value::Null) => Some(None),
        Some(Value::Bool(b)) => Some(Some(*b)),
        _ => None,
    };
    let author = bounded_text_val(obj.get("author"), 128);
    let head_sha = obj.get("headSha").and_then(Value::as_str).and_then(normalize_sha);
    let is_draft = (obj.get("isDraft").and_then(Value::as_bool) == Some(true)).then_some(true);
    Some(ChatPullRequestSnapshot {
        title,
        state,
        is_draft,
        head_branch,
        base_branch,
        head_sha,
        author,
        review_decision,
        mergeable,
        checks_state,
        synced_at,
    })
}

pub fn normalize_chat_pull_request_link(value: &Value) -> Option<ChatPullRequestLink> {
    let obj = value.as_object()?;
    let pr_ref = normalize_pull_request_ref(value)?;
    let linked_at = positive_timestamp(obj.get("linkedAt"))?;
    let url = canonical_github_pull_request_url(&pr_ref);
    let snapshot = obj.get("snapshot").and_then(normalize_chat_pull_request_snapshot);
    Some(ChatPullRequestLink {
        host: pr_ref.host,
        repository: pr_ref.repository,
        number: pr_ref.number,
        url,
        source: normalize_chat_pull_request_source(obj.get("source")),
        linked_at,
        snapshot,
    })
}

pub fn is_safe_chat_pull_request_chat_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub fn parse_sidebar_chat_ids(value: &Value) -> Result<Vec<String>, String> {
    let Some(arr) = value.as_array() else {
        return Err("chatIds must be an array.".to_owned());
    };
    if arr.len() > MAX_SIDEBAR_PULL_REQUEST_CHATS {
        return Err(format!("chatIds must list at most {MAX_SIDEBAR_PULL_REQUEST_CHATS} chats."));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str()
            && is_safe_chat_pull_request_chat_id(s)
            && seen.insert(s.to_owned())
        {
            out.push(s.to_owned());
        }
    }
    Ok(out)
}

pub fn normalize_chat_pull_request_create_intent(value: &Value) -> Option<ChatPullRequestCreateIntent> {
    let obj = value.as_object()?;
    let host = obj.get("host").and_then(Value::as_str).and_then(normalize_github_host)?;
    let repository = obj.get("repository").and_then(Value::as_str).and_then(normalize_github_repository_identity)?;
    let head_branch = normalize_branch(obj.get("headBranch"))?;
    let base_branch = normalize_branch(obj.get("baseBranch"))?;
    let title = bounded_text_val(obj.get("title"), MAX_CHAT_PULL_REQUEST_TITLE_CHARS)?;
    let requested_at = positive_timestamp(obj.get("requestedAt"))?;
    let operation_id = bounded_text_val(obj.get("operationId"), 64)?;
    if !is_valid_operation_id(&operation_id) {
        return None;
    }
    let expected_head_sha = match obj.get("expectedHeadSha") {
        None => None,
        Some(v) => {
            let sha = v.as_str().and_then(normalize_sha)?;
            Some(sha)
        }
    };
    Some(ChatPullRequestCreateIntent {
        operation_id,
        host,
        repository,
        head_branch,
        base_branch,
        expected_head_sha,
        title,
        requested_at,
    })
}

/// Credential-free GitHub selector from the exact endpoint used by a push.
pub fn pull_request_repository_from_push_endpoint(endpoint: &str) -> Option<String> {
    if endpoint != endpoint.trim() || endpoint.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let (host, repository) = if let Some(rest) = endpoint.strip_prefix("git@")
        && let Some((raw_host, raw_repo)) = rest.split_once(':')
        && !raw_host.contains(':')
        && raw_repo.matches('/').count() == 1
    {
        (normalize_github_host(raw_host)?, normalize_github_repository_identity(raw_repo)?)
    } else {
        let url = Url::parse(endpoint).ok()?;
        let scheme = url.scheme();
        if (scheme != "https" && scheme != "ssh")
            || url.port().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.password().is_some()
        {
            return None;
        }
        if !url.username().is_empty() && (scheme != "ssh" || url.username() != "git") {
            return None;
        }
        let host = normalize_github_host(url.host_str()?)?;
        let path = url.path().strip_prefix('/').unwrap_or(url.path());
        let repo = normalize_github_repository_identity(path)?;
        (host, repo)
    };
    Some(format!("{host}/{repository}"))
}

pub fn parse_pull_request_repository(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(s) = val.as_str() else {
        return Err("The pull request repository is invalid.".to_owned());
    };
    if s.len() > 454 {
        return Err("The pull request repository is invalid.".to_owned());
    }
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 3 {
        return Err("The pull request repository is invalid.".to_owned());
    }
    let normalized_host = normalize_github_host(parts[0]);
    let repository = normalize_github_repository_identity(&format!("{}/{}", parts[1], parts[2]));
    match (normalized_host, repository) {
        (Some(h), Some(r)) if !parts[1].is_empty() && !parts[2].is_empty() => Ok(Some(format!("{h}/{r}"))),
        _ => Err("The pull request repository is invalid.".to_owned()),
    }
}
