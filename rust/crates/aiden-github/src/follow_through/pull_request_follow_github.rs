//! Port of `main/services/follow-through/pull-request-follow-github.ts`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

use regex::Regex;
use serde_json::{Value, json};
use url::Url;

use super::pull_request_follow::{FollowedCheck, FollowedComment, FollowedCommentKind, PullRequestObservation};
use super::tail_text;
use crate::api::{CancelToken, GitHubApi, GitHubApiError, GitHubApiResult, GitHubGraphQlRequest, GitHubRestRequest};
use crate::pr_graphql::{PULL_REQUEST_FRAGMENT, pull_request_from_graphql};
use crate::pr_parse::{bounded_string, safe_http_url};

const MAX_BODY_CHARS: usize = 20_000;
pub const FOLLOW_LOG_TAIL_CHARS: usize = 3_000;
const PERMISSION_TTL_MS: i64 = 60 * 60_000;

pub const SKIPPED_BOT_LOGINS: &[&str] = &["vercel", "netlify", "codecov", "github-actions", "dependabot"];

const FOLLOW_QUERY_BODY: &str = r#"query AidenFollowPullRequest($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    nameWithOwner
    owner { login }
    pullRequest(number: $number) {
      ...AidenPullRequest
      comments(last: 30) { nodes { id author { __typename login } authorAssociation body createdAt url } }
      reviews(last: 30) { nodes { id author { __typename login } authorAssociation state body submittedAt url
        comments(first: 20) { nodes { id author { __typename login } authorAssociation body createdAt url path } } } }
    }
  }
}"#;

fn follow_query() -> String {
    format!("{FOLLOW_QUERY_BODY}\n{PULL_REQUEST_FRAGMENT}")
}

/// Minimal GitHub API surface needed by `PullRequestFollowReader` (implemented for `GitHubApi`).
pub trait FollowGitHubApi: Send + Sync {
    fn graphql(&self, req: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError>;
    fn rest(&self, req: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError>;
}

impl FollowGitHubApi for GitHubApi {
    fn graphql(&self, req: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError> {
        GitHubApi::graphql(self, req)
    }

    fn rest(&self, req: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError> {
        GitHubApi::rest(self, req)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowTarget {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub head_sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowProbe {
    pub etags: Option<BTreeMap<String, String>>,
    pub skip_if_unchanged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowReadResult {
    Ok {
        observation: PullRequestObservation,
        viewer: Option<String>,
        etags: Option<BTreeMap<String, String>>,
        probed_unchanged: bool,
    },
    Unchanged,
    Gone {
        message: String,
    },
    Retry {
        message: String,
        retry_at: Option<i64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawComment {
    pub id: String,
    pub kind: FollowedCommentKind,
    pub author: String,
    pub bot: bool,
    pub association: String,
    pub body: String,
    pub url: Option<String>,
    pub created_at: i64,
    pub path: Option<String>,
    pub review_state: Option<String>,
}

/// Comment text keeps its lines (`\n`) and tabs (`\t`); other control characters are removed.
#[must_use]
pub fn comment_body(value: Option<&Value>) -> String {
    let Some(s) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
    normalized.chars().filter(|&ch| !ch.is_control() || ch == '\n' || ch == '\t').take(MAX_BODY_CHARS).collect()
}

fn parse_timestamp_ms(value: Option<&Value>) -> i64 {
    let Some(s) = value.and_then(Value::as_str) else {
        return 0;
    };
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        .map(|dt| (dt.unix_timestamp_nanos() / 1_000_000) as i64)
        .unwrap_or(0)
}

fn nodes(connection: Option<&Value>) -> &[Value] {
    connection
        .and_then(Value::as_object)
        .and_then(|o| o.get("nodes"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn raw_comment(node: &Value, kind: FollowedCommentKind, time_field: &str) -> Option<RawComment> {
    let obj = node.as_object()?;
    let id = bounded_string(obj.get("id"), 200)?;
    let author_obj = obj.get("author")?.as_object()?;
    let author = bounded_string(author_obj.get("login"), 128)?;
    let bot = author_obj.get("__typename").and_then(Value::as_str) == Some("Bot");
    let association = bounded_string(obj.get("authorAssociation"), 40).unwrap_or_else(|| "NONE".into());
    let path = bounded_string(obj.get("path"), 500);
    let review_state = if kind == FollowedCommentKind::Review { bounded_string(obj.get("state"), 40) } else { None };
    let url = safe_http_url(obj.get("url"));
    Some(RawComment {
        id,
        kind,
        author,
        bot,
        association,
        body: comment_body(obj.get("body")),
        url,
        created_at: parse_timestamp_ms(obj.get(time_field)),
        path,
        review_state,
    })
}

/// Every comment, review, and review comment returned by the GraphQL read.
#[must_use]
pub fn comments_from_pull_request(pr: &serde_json::Map<String, Value>) -> Vec<RawComment> {
    let mut out = Vec::new();
    for node in nodes(pr.get("comments")) {
        if let Some(c) = raw_comment(node, FollowedCommentKind::Comment, "createdAt") {
            out.push(c);
        }
    }
    for node in nodes(pr.get("reviews")) {
        if let Some(mut review) = raw_comment(node, FollowedCommentKind::Review, "submittedAt") {
            let has_body = !review.body.trim().is_empty();
            let notable_state = review.review_state.as_deref().is_some_and(|s| s != "COMMENTED");
            if has_body || notable_state {
                if !has_body && let Some(state) = &review.review_state {
                    review.body = format!("({})", state.to_lowercase().replace('_', " "));
                }
                out.push(review);
            }
        }
        if let Some(obj) = node.as_object() {
            for inner in nodes(obj.get("comments")) {
                if let Some(c) = raw_comment(inner, FollowedCommentKind::ReviewComment, "createdAt") {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// `https://github.com/o/r/actions/runs/1/job/2` -> `Some("2")`.
#[must_use]
pub fn actions_job_id(url: Option<&str>) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"/actions/runs/\d+/job/(\d+)(?:/|$)").unwrap_or_else(|_| unreachable!()));
    let parsed = Url::parse(url?).ok()?;
    re.captures(parsed.path()).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned())
}

/// Strip BOM, ANSI escape sequences, non-printable control characters, and Actions line timestamps.
#[must_use]
pub fn clean_job_log(text: &str) -> String {
    static ANSI_RE: OnceLock<Regex> = OnceLock::new();
    static TS_RE: OnceLock<Regex> = OnceLock::new();
    let ansi = ANSI_RE.get_or_init(|| {
        Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])")
            .unwrap_or_else(|_| unreachable!())
    });
    let ts = TS_RE.get_or_init(|| {
        Regex::new(r"(?m)^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z ?").unwrap_or_else(|_| unreachable!())
    });
    let stripped_bom = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let normalized = stripped_bom.replace("\r\n", "\n").replace('\r', "\n");
    let no_ansi = ansi.replace_all(&normalized, "");
    let cleaned: String = no_ansi.chars().filter(|&ch| !ch.is_control() || ch == '\n' || ch == '\t').collect();
    ts.replace_all(&cleaned, "").into_owned()
}

/// An app account whose comments count as review findings.
#[must_use]
pub fn is_review_bot(login: &str) -> bool {
    let lower = login.to_lowercase();
    let stripped = lower.strip_suffix("[bot]").unwrap_or(&lower);
    !SKIPPED_BOT_LOGINS.contains(&stripped)
}

/// The REST objects whose entity tags show a change: the PR and its head commit's checks/status.
#[must_use]
pub fn follow_probe_paths(repository: &str, number: u64, head_sha: Option<&str>) -> Vec<String> {
    let mut paths = vec![format!("/repos/{repository}/pulls/{number}")];
    if let Some(sha) = head_sha
        && sha.len() == 40
        && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        paths.push(format!("/repos/{repository}/commits/{sha}/check-runs?per_page=100&filter=latest"));
        paths.push(format!("/repos/{repository}/commits/{sha}/status"));
    }
    paths
}

fn retryable(result: GitHubApiResult) -> FollowReadResult {
    match result {
        GitHubApiResult::RateLimited { retry_at, .. } => FollowReadResult::Retry {
            message: "GitHub's rate limit was reached; Aiden will try again later.".into(),
            retry_at: retry_at.filter(|&t| t > 0),
        },
        GitHubApiResult::Unavailable { .. } | GitHubApiResult::Unauthorized { .. } => FollowReadResult::Retry {
            message: "Aiden is not signed in to GitHub. Sign in with the gh command-line tool.".into(),
            retry_at: None,
        },
        GitHubApiResult::NotFound { .. } => {
            FollowReadResult::Gone { message: "GitHub could not find this pull request.".into() }
        }
        GitHubApiResult::Failed { message, .. } => FollowReadResult::Retry {
            message: if message.is_empty() { "GitHub could not be read.".into() } else { message },
            retry_at: None,
        },
        GitHubApiResult::Ok { .. } | GitHubApiResult::NotModified { .. } => {
            FollowReadResult::Retry { message: "GitHub could not be read.".into(), retry_at: None }
        }
    }
}

fn percent_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

struct CachedPermission {
    write: bool,
    at: i64,
}

struct InFlightPermission {
    cancel: CancelToken,
    waiters: usize,
    done: bool,
    result: Option<Result<bool, GitHubApiError>>,
}

struct ReaderState {
    permissions: HashMap<String, CachedPermission>,
    in_flight: HashMap<String, Arc<(Mutex<InFlightPermission>, Condvar)>>,
}

fn lock_reader(m: &Mutex<ReaderState>) -> MutexGuard<'_, ReaderState> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Trait implemented by `PullRequestFollowReader` (and fakes in `PullRequestFollows` tests).
pub trait FollowReader: Send + Sync {
    fn read(
        &self,
        target: &FollowTarget,
        cancel: Option<&CancelToken>,
        probe: Option<&FollowProbe>,
    ) -> Result<FollowReadResult, GitHubApiError>;

    fn job_log_tail(
        &self,
        host: &str,
        repository: &str,
        check: &FollowedCheck,
        cancel: Option<&CancelToken>,
    ) -> Option<String>;
}

pub struct PullRequestFollowReader {
    api: Arc<dyn FollowGitHubApi>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    state: Arc<Mutex<ReaderState>>,
}

impl PullRequestFollowReader {
    pub fn new(api: Arc<dyn FollowGitHubApi>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            api,
            now,
            state: Arc::new(Mutex::new(ReaderState { permissions: HashMap::new(), in_flight: HashMap::new() })),
        }
    }

    pub fn read(
        &self,
        target: &FollowTarget,
        cancel: Option<&CancelToken>,
        probe: Option<&FollowProbe>,
    ) -> Result<FollowReadResult, GitHubApiError> {
        let mut parts = target.repository.splitn(2, '/');
        let (Some(owner), Some(name)) = (parts.next(), parts.next()) else {
            return Ok(FollowReadResult::Gone { message: "The repository name is invalid.".into() });
        };
        if owner.is_empty() || name.is_empty() {
            return Ok(FollowReadResult::Gone { message: "The repository name is invalid.".into() });
        }

        let mut etags: Option<BTreeMap<String, String>> = None;
        let mut probed_unchanged = false;
        if let Some(probe_cfg) = probe {
            let known = probe_cfg.etags.clone().unwrap_or_default();
            match self.probe(target, &known, cancel)? {
                ProbeOutcome::Retry(res) => return Ok(res),
                ProbeOutcome::Done { etags: new_etags, unchanged } => {
                    probed_unchanged = unchanged;
                    if unchanged && probe_cfg.skip_if_unchanged {
                        return Ok(FollowReadResult::Unchanged);
                    }
                    if !new_etags.is_empty() {
                        etags = Some(new_etags);
                    }
                }
            }
        }

        if cancel.is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }

        let gql_res = self.api.graphql(GitHubGraphQlRequest {
            host: target.host.clone(),
            operation: "pr.follow".into(),
            query: follow_query(),
            variables: Some(json!({ "owner": owner, "name": name, "number": target.number })),
            interactive: false,
            cancel: cancel.cloned(),
            timeout_ms: None,
        })?;
        let data = match gql_res {
            GitHubApiResult::Ok { data, .. } => data,
            other => return Ok(retryable(other)),
        };
        let Some(repo_obj) = data.get("repository").and_then(Value::as_object) else {
            return Ok(FollowReadResult::Gone { message: "GitHub could not find this pull request.".into() });
        };
        let Some(raw_pr_val) = repo_obj.get("pullRequest") else {
            return Ok(FollowReadResult::Gone { message: "GitHub could not find this pull request.".into() });
        };
        let Some(raw_pr) = raw_pr_val.as_object() else {
            return Ok(FollowReadResult::Gone { message: "GitHub could not find this pull request.".into() });
        };
        let summary = match pull_request_from_graphql(raw_pr_val) {
            Ok(s) => s.summary,
            Err(e) => return Ok(FollowReadResult::Retry { message: e, retry_at: None }),
        };
        let repo_owner = repo_obj
            .get("owner")
            .and_then(Value::as_object)
            .and_then(|o| bounded_string(o.get("login"), 128))
            .map(|s| s.to_lowercase());
        let viewer = data.get("viewer").and_then(Value::as_object).and_then(|o| bounded_string(o.get("login"), 128));

        let raw_comments = comments_from_pull_request(raw_pr);
        let comments_results: Vec<Result<FollowedComment, GitHubApiError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = raw_comments
                .into_iter()
                .map(|comment| {
                    let host = &target.host;
                    let repository = &target.repository;
                    let repo_owner_ref = repo_owner.as_deref();
                    let viewer_ref = viewer.as_deref();
                    scope.spawn(move || {
                        if cancel.is_some_and(CancelToken::is_aborted) {
                            return Err(GitHubApiError::Aborted);
                        }
                        let trusted = self.trusted(host, repository, &comment, repo_owner_ref, viewer_ref, cancel)?;
                        if cancel.is_some_and(CancelToken::is_aborted) {
                            return Err(GitHubApiError::Aborted);
                        }
                        let by_viewer = viewer_ref.is_some_and(|v| v.eq_ignore_ascii_case(&comment.author));
                        Ok(FollowedComment {
                            id: comment.id,
                            kind: comment.kind,
                            author: comment.author,
                            trusted,
                            bot: comment.bot,
                            by_viewer,
                            own_echo: false,
                            body: comment.body,
                            url: comment.url,
                            created_at: comment.created_at,
                            path: comment.path,
                            review_state: comment.review_state,
                        })
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap_or(Err(GitHubApiError::Aborted))).collect()
        });

        let mut comments = Vec::with_capacity(comments_results.len());
        for res in comments_results {
            comments.push(res?);
        }

        let checks: Vec<FollowedCheck> =
            summary.checks.into_iter().map(|c| FollowedCheck { name: c.name, status: c.status, url: c.url }).collect();

        Ok(FollowReadResult::Ok {
            viewer,
            etags,
            probed_unchanged,
            observation: PullRequestObservation {
                title: summary.title,
                url: summary.url,
                state: summary.state,
                head_sha: summary.head_sha,
                mergeable: summary.mergeable,
                checks_state: summary.checks_state,
                checks,
                comments,
            },
        })
    }

    fn probe(
        &self,
        target: &FollowTarget,
        known: &BTreeMap<String, String>,
        cancel: Option<&CancelToken>,
    ) -> Result<ProbeOutcome, GitHubApiError> {
        if cancel.is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }
        let paths = follow_probe_paths(&target.repository, target.number, target.head_sha.as_deref());
        let sibling_cancel = CancelToken::new();
        let rate_limited: Mutex<Option<FollowReadResult>> = Mutex::new(None);

        if let Some(caller) = cancel {
            let sib = sibling_cancel.clone();
            caller.on_abort(move || sib.abort());
        }

        let settled = std::thread::scope(|scope| {
            let handles: Vec<_> = paths
                .into_iter()
                .map(|path| {
                    let prev = known.get(&path).cloned();
                    let sib = sibling_cancel.clone();
                    let rl = &rate_limited;
                    let host = target.host.clone();
                    scope.spawn(move || {
                        let req = GitHubRestRequest {
                            host,
                            operation: "pr.follow.probe".into(),
                            method: "GET".into(),
                            path: path.clone(),
                            body: None,
                            accept: None,
                            text: false,
                            if_none_match: prev.clone(),
                            interactive: false,
                            cancel: Some(sib.clone()),
                            timeout_ms: None,
                        };
                        match self.api.rest(req) {
                            Ok(res) => {
                                if matches!(res, GitHubApiResult::RateLimited { .. }) {
                                    let mut g = rl.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                    if g.is_none() {
                                        *g = Some(retryable(res.clone()));
                                    }
                                    sib.abort();
                                }
                                Ok(Some((path, prev, res)))
                            }
                            Err(GitHubApiError::Aborted)
                                if sib.is_aborted() && !cancel.is_some_and(CancelToken::is_aborted) =>
                            {
                                Ok(None)
                            }
                            Err(e) => Err(e),
                        }
                    })
                })
                .collect();

            let mut results = Vec::with_capacity(handles.len());
            for h in handles {
                results.push(h.join().unwrap_or(Err(GitHubApiError::Aborted)));
            }
            results
        });

        if cancel.is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }
        if let Some(rl) = rate_limited.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
            return Ok(ProbeOutcome::Retry(rl));
        }

        let mut etags = BTreeMap::new();
        let mut unchanged = true;
        for entry in settled {
            let Some((path, prev, res)) = entry? else {
                continue;
            };
            match res {
                GitHubApiResult::NotModified { etag } => {
                    if let Some(tag) = etag.or(prev) {
                        etags.insert(path, tag);
                    }
                }
                GitHubApiResult::Ok { etag, .. } => {
                    unchanged = false;
                    if let Some(tag) = etag {
                        etags.insert(path, tag);
                    }
                }
                _ => {
                    unchanged = false;
                }
            }
        }
        Ok(ProbeOutcome::Done { etags, unchanged })
    }

    pub fn job_log_tail(
        &self,
        host: &str,
        repository: &str,
        check: &FollowedCheck,
        cancel: Option<&CancelToken>,
    ) -> Option<String> {
        let job_id = actions_job_id(check.url.as_deref())?;
        let res = self
            .api
            .rest(GitHubRestRequest {
                host: host.to_owned(),
                operation: "pr.follow.log".into(),
                method: "GET".into(),
                path: format!("/repos/{repository}/actions/jobs/{job_id}/logs"),
                body: None,
                accept: Some("application/vnd.github+json".into()),
                text: true,
                if_none_match: None,
                interactive: false,
                cancel: cancel.cloned(),
                timeout_ms: None,
            })
            .ok()?;
        match res {
            GitHubApiResult::Ok { data: Value::String(text), .. } => {
                let cleaned = clean_job_log(&text);
                let (tail, _) = tail_text(cleaned.trim_end(), FOLLOW_LOG_TAIL_CHARS);
                Some(tail)
            }
            _ => None,
        }
    }

    fn trusted(
        &self,
        host: &str,
        repository: &str,
        comment: &RawComment,
        repo_owner: Option<&str>,
        viewer: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitHubApiError> {
        let login = comment.author.to_lowercase();
        if comment.bot {
            return Ok(is_review_bot(&login));
        }
        if comment.association == "OWNER" || repo_owner == Some(login.as_str()) {
            return Ok(true);
        }
        if viewer.is_some_and(|v| v.eq_ignore_ascii_case(&comment.author)) {
            return Ok(true);
        }
        if !matches!(comment.association.as_str(), "MEMBER" | "COLLABORATOR") {
            return Ok(false);
        }
        let key = format!("{}/{}/{}", host.to_lowercase(), repository.to_lowercase(), login);
        {
            let st = lock_reader(&self.state);
            if let Some(cached) = st.permissions.get(&key)
                && (self.now)() - cached.at < PERMISSION_TTL_MS
            {
                return Ok(cached.write);
            }
        }
        self.permission(host, repository, &comment.author, &key, cancel)
    }

    fn permission(
        &self,
        host: &str,
        repository: &str,
        author: &str,
        key: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitHubApiError> {
        if cancel.is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }
        let (entry, is_leader) = {
            let mut st = lock_reader(&self.state);
            if let Some(existing) = st.in_flight.get(key) {
                let mut guard = existing.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.waiters += 1;
                (Arc::clone(existing), false)
            } else {
                let cell = Arc::new((
                    Mutex::new(InFlightPermission {
                        cancel: CancelToken::new(),
                        waiters: 1,
                        done: false,
                        result: None,
                    }),
                    Condvar::new(),
                ));
                st.in_flight.insert(key.to_owned(), Arc::clone(&cell));
                (cell, true)
            }
        };

        if is_leader {
            let api = Arc::clone(&self.api);
            let state = Arc::clone(&self.state);
            let now = Arc::clone(&self.now);
            let host = host.to_owned();
            let repo = repository.to_owned();
            let author = author.to_owned();
            let key_owned = key.to_owned();
            let cell = Arc::clone(&entry);
            let shared_cancel = cell.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cancel.clone();
            std::thread::spawn(move || {
                let outcome = match api.rest(GitHubRestRequest {
                    host,
                    operation: "pr.follow.permission".into(),
                    method: "GET".into(),
                    path: format!("/repos/{repo}/collaborators/{}/permission", percent_encode_segment(&author)),
                    body: None,
                    accept: None,
                    text: false,
                    if_none_match: None,
                    interactive: false,
                    cancel: Some(shared_cancel),
                    timeout_ms: None,
                }) {
                    Ok(GitHubApiResult::Ok { data, .. }) => {
                        let perm = bounded_string(data.get("permission"), 40).map(|s| s.to_lowercase());
                        let role = bounded_string(data.get("role_name"), 40).map(|s| s.to_lowercase());
                        let is_write = |s: Option<&str>| matches!(s, Some("admin" | "maintain" | "write"));
                        let write = is_write(perm.as_deref()) || is_write(role.as_deref());
                        lock_reader(&state)
                            .permissions
                            .insert(key_owned.clone(), CachedPermission { write, at: now() });
                        Ok(write)
                    }
                    Ok(_) => Ok(false),
                    Err(e) => Err(e),
                };
                {
                    let mut st = lock_reader(&state);
                    if st.in_flight.get(&key_owned).is_some_and(|cur| Arc::ptr_eq(cur, &cell)) {
                        st.in_flight.remove(&key_owned);
                    }
                }
                let mut g = cell.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                g.done = true;
                g.result = Some(outcome);
                cell.1.notify_all();
            });
        }

        let mut g = entry.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if g.done {
                return g.result.clone().unwrap_or(Ok(false));
            }
            if cancel.is_some_and(CancelToken::is_aborted) {
                g.waiters = g.waiters.saturating_sub(1);
                if g.waiters == 0 {
                    g.cancel.abort();
                    let mut st = lock_reader(&self.state);
                    if st.in_flight.get(key).is_some_and(|cur| Arc::ptr_eq(cur, &entry)) {
                        st.in_flight.remove(key);
                    }
                }
                return Err(GitHubApiError::Aborted);
            }
            let (next, _) = entry
                .1
                .wait_timeout(g, std::time::Duration::from_millis(5))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g = next;
        }
    }
}

enum ProbeOutcome {
    Done { etags: BTreeMap<String, String>, unchanged: bool },
    Retry(FollowReadResult),
}

impl FollowReader for PullRequestFollowReader {
    fn read(
        &self,
        target: &FollowTarget,
        cancel: Option<&CancelToken>,
        probe: Option<&FollowProbe>,
    ) -> Result<FollowReadResult, GitHubApiError> {
        PullRequestFollowReader::read(self, target, cancel, probe)
    }

    fn job_log_tail(
        &self,
        host: &str,
        repository: &str,
        check: &FollowedCheck,
        cancel: Option<&CancelToken>,
    ) -> Option<String> {
        PullRequestFollowReader::job_log_tail(self, host, repository, check, cancel)
    }
}
