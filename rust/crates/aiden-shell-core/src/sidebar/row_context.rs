//! What a sidebar chat row says about its code context (TS `renderer/lib/chat-row-context.ts`),
//! with the pull request URL identity it needs from `renderer/shared/chat-pull-requests.ts`.

use std::collections::HashSet;

/// TS `ChatPullRequestState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestState {
    /// `open`.
    Open,
    /// `closed`.
    Closed,
    /// `merged`.
    Merged,
}

/// TS `ChatPullRequestChecksState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestChecksState {
    /// `passing`.
    Passing,
    /// `failing`.
    Failing,
    /// `pending`.
    Pending,
}

/// TS `ChatPullRequestRef`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestRef {
    /// Lowercase host.
    pub host: String,
    /// Normalized `owner/repo`.
    pub repository: String,
    /// Number.
    pub number: u64,
}

/// TS `pullRequestRefKey`.
#[must_use]
pub fn pull_request_ref_key(r: &PullRequestRef) -> String {
    format!("{}/{}#{}", r.host, r.repository, r.number)
}

const MAX_STRING_CHARS: usize = 2_048;
const MAX_HOST_CHARS: usize = 253;
const MAX_REPOSITORY_CHARS: usize = 200;

/// TS `boundedText`: control runs become one space, then trim and cap (UTF-16 units).
fn bounded_text(value: &str, max: usize) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut in_control = false;
    for c in value.chars() {
        if c.is_control() {
            if !in_control {
                out.push(' ');
            }
            in_control = true;
        } else {
            out.push(c);
            in_control = false;
        }
    }
    let trimmed = aiden_shared::js::trim(&out);
    if trimmed.is_empty() {
        return None;
    }
    let units: Vec<u16> = trimmed.encode_utf16().take(max).collect();
    Some(String::from_utf16_lossy(&units))
}

fn is_hostname(text: &str) -> bool {
    let bytes = text.as_bytes();
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    match bytes {
        [] => false,
        [only] => edge(*only),
        [first, middle @ .., last] => {
            edge(*first)
                && edge(*last)
                && middle.len() <= 251
                && middle.iter().all(|&b| edge(b) || b == b'.' || b == b'-')
        }
    }
}

/// TS `normalizeGitHubHost`.
#[must_use]
pub fn normalize_github_host(value: &str) -> Option<String> {
    let lowered = bounded_text(value, MAX_HOST_CHARS)?.to_lowercase();
    is_hostname(&lowered).then_some(lowered)
}

/// TS `normalizeGitHubRepositoryIdentity`.
#[must_use]
pub fn normalize_github_repository_identity(value: &str) -> Option<String> {
    let lowered = bounded_text(value, MAX_REPOSITORY_CHARS)?.to_lowercase();
    let lowered = lowered.strip_suffix(".git").unwrap_or(&lowered);
    let lowered = lowered.trim_end_matches('/');
    let slash = lowered.find('/')?;
    if slash == 0 || Some(slash) != lowered.rfind('/') {
        return None;
    }
    let (owner, repo) = (&lowered[..slash], &lowered[slash + 1..]);
    let owner_ok = !owner.is_empty()
        && owner.len() <= 39
        && owner.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && owner.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let repo_ok = (1..=100).contains(&repo.len())
        && repo.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    (owner_ok && repo_ok).then(|| format!("{owner}/{repo}"))
}

/// TS `parseGitHubPullRequestUrl` for absolute `http(s)` URLs without credentials. The WHATWG URL
/// parser is approximated: scheme and host are case-folded, a port is dropped, query and
/// fragment are ignored.
#[must_use]
pub fn parse_github_pull_request_url(value: &str) -> Option<PullRequestRef> {
    let text = bounded_text(value, MAX_STRING_CHARS)?;
    let (scheme, rest) = text.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if let Some((userinfo, _)) = authority.rsplit_once('@')
        && !userinfo.is_empty()
        && userinfo != ":"
    {
        return None;
    }
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host_port.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => host_port,
    };
    let host = normalize_github_host(host)?;
    let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
    let segments: Vec<&str> = tail[..path_end].split('/').filter(|s| !s.is_empty()).collect();
    let [owner, repo, marker, raw_number] = segments.as_slice() else { return None };
    if *marker != "pull" && *marker != "pulls" {
        return None;
    }
    if !(1..=9).contains(&raw_number.len()) || !raw_number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u64 = raw_number.parse().ok()?;
    if number == 0 {
        return None;
    }
    let repository = normalize_github_repository_identity(&format!("{owner}/{repo}"))?;
    Some(PullRequestRef { host, repository, number })
}

/// The linked PR fields a row reads (TS `ChatPullRequestView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedPullRequest {
    /// Identity.
    pub reference: PullRequestRef,
    /// URL.
    pub url: String,
    /// Title.
    pub title: Option<String>,
    /// Stored state.
    pub state: Option<PullRequestState>,
    /// Draft.
    pub is_draft: Option<bool>,
    /// Stored checks (never shown alone).
    pub checks_state: Option<PullRequestChecksState>,
}

/// The branch PR fields a row reads (TS `GitHubPullRequestSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPullRequest {
    /// Number.
    pub number: u64,
    /// Title.
    pub title: String,
    /// URL.
    pub url: String,
    /// State.
    pub state: PullRequestState,
    /// Draft.
    pub is_draft: Option<bool>,
    /// Live checks.
    pub checks_state: Option<PullRequestChecksState>,
}

/// TS `SidebarRowPullRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarRowPullRequest {
    /// Number.
    pub number: u64,
    /// URL.
    pub url: String,
    /// Title.
    pub title: Option<String>,
    /// State.
    pub state: PullRequestState,
    /// Draft.
    pub is_draft: bool,
    /// Checks (meaningful only while open and ready).
    pub checks_state: Option<PullRequestChecksState>,
}

fn discovered_ref_key(discovered: &DiscoveredPullRequest) -> Option<String> {
    parse_github_pull_request_url(&discovered.url)
        .filter(|r| r.number == discovered.number)
        .map(|r| pull_request_ref_key(&r))
}

/// TS `sidebarRowPullRequest`.
#[must_use]
pub fn sidebar_row_pull_request(
    linked: Option<&LinkedPullRequest>,
    discovered: Option<&DiscoveredPullRequest>,
    dismissed: &[String],
) -> Option<SidebarRowPullRequest> {
    let discovered_key = discovered.and_then(discovered_ref_key);
    let live = match &discovered_key {
        Some(key) if !dismissed.contains(key) => discovered,
        _ => None,
    };
    if let Some(linked) = linked {
        let same = live.filter(|_| discovered_key.as_deref() == Some(pull_request_ref_key(&linked.reference).as_str()));
        let state = if linked.state == Some(PullRequestState::Merged) {
            PullRequestState::Merged
        } else {
            same.map(|s| s.state).or(linked.state).unwrap_or(PullRequestState::Open)
        };
        return Some(SidebarRowPullRequest {
            number: linked.reference.number,
            url: linked.url.clone(),
            title: same.map(|s| s.title.clone()).or_else(|| linked.title.clone()),
            state,
            is_draft: match same {
                Some(s) => s.is_draft.unwrap_or(false),
                None => linked.is_draft.unwrap_or(false),
            },
            checks_state: same.and_then(|s| s.checks_state),
        });
    }
    let live = live?;
    Some(SidebarRowPullRequest {
        number: live.number,
        url: live.url.clone(),
        title: Some(live.title.clone()),
        state: live.state,
        is_draft: live.is_draft.unwrap_or(false),
        checks_state: live.checks_state,
    })
}

/// TS `rowPullRequestChecks`.
#[must_use]
pub fn row_pull_request_checks(pr: &SidebarRowPullRequest) -> Option<PullRequestChecksState> {
    if pr.state != PullRequestState::Open || pr.is_draft { None } else { pr.checks_state }
}

/// TS `rowPullRequestStateLabel`.
#[must_use]
pub fn row_pull_request_state_label(pr: &SidebarRowPullRequest) -> &'static str {
    match pr.state {
        PullRequestState::Merged => "Merged",
        PullRequestState::Closed => "Closed",
        PullRequestState::Open if pr.is_draft => "Draft",
        PullRequestState::Open => "Open",
    }
}

/// TS `rowPullRequestLabel`, e.g. "Pull request #42, open, checks failing".
#[must_use]
pub fn row_pull_request_label(pr: &SidebarRowPullRequest) -> String {
    let mut parts = vec![format!("Pull request #{}", pr.number), row_pull_request_state_label(pr).to_lowercase()];
    if let Some(checks) = row_pull_request_checks(pr) {
        parts.push(
            match checks {
                PullRequestChecksState::Passing => "checks passing",
                PullRequestChecksState::Failing => "checks failing",
                PullRequestChecksState::Pending => "checks running",
            }
            .to_owned(),
        );
    }
    parts.join(", ")
}

/// TS `rowWorktreeLabel`.
#[must_use]
pub fn row_worktree_label(branch: &str) -> String {
    format!("Worktree on {branch}")
}

/// TS `sidebarPullRequestChatIds`: expanded groups' chats first, then the rest, capped, sorted.
#[must_use]
pub fn sidebar_pull_request_chat_ids(
    chats: &[(&str, Option<&str>)],
    expanded_workspace_ids: &HashSet<String>,
    max: usize,
) -> Vec<String> {
    let expanded = |ws: Option<&str>| ws.is_some_and(|w| !w.is_empty() && expanded_workspace_ids.contains(w));
    let mut ids: Vec<String> = chats
        .iter()
        .filter(|(_, ws)| expanded(*ws))
        .chain(chats.iter().filter(|(_, ws)| !expanded(*ws)))
        .take(max)
        .map(|(id, _)| (*id).to_owned())
        .collect();
    ids.sort();
    ids
}
