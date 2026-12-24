//! The current branch's pull request, for the `pull_request` tool
//! (`github/pull-request-port-core.ts`).
//!
//! Which thread, run and pull request a call may touch is asked of GitHub again on every call:
//! ids come from the model, and a person can join a bot's thread at any moment.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::api::{CancelToken, GitHubApi, GitHubApiError, GitHubApiResult, GitHubGraphQlRequest, GitHubRestRequest};
use crate::chat_pull_requests::ChatPullRequestAvailability;
use crate::local_repository::{LocalRepositoryResult, RepositoryResolver};
use crate::pr_graphql::PullRequestEntryReader;
use crate::pr_parse::{GitHubPullRequestCheck, GitHubPullRequestSummary, pull_request_identity_from_summary};
use crate::pr_service::{
    GitHubPullRequestCreateInput, GitHubPullRequestCreateResult, GitHubPullRequestService,
    GitHubPullRequestServiceOptions, GitHubPullRequestStatus,
};

type Outcome<T = Value> = Result<T, String>;

/// Bots that report on infrastructure. Their threads are not reviews.
const INFRA_BOTS: &[&str] = &["vercel", "netlify", "codecov", "github-actions", "dependabot"];
const EXCERPT_CHARS: usize = 400;

/// What the port reads GitHub and the folder's repository through.
pub trait WorkspacePullRequestSource: Send + Sync {
    /// The folder's own GitHub repository.
    fn repository(&self, folder: &Path) -> LocalRepositoryResult;
    /// The current branch's pull request.
    fn current(&self, folder: &Path, cancel: Option<CancelToken>) -> Result<GitHubPullRequestStatus, GitHubApiError>;
    /// Opens one with `gh`.
    fn create(
        &self,
        folder: &Path,
        input: &GitHubPullRequestCreateInput,
        cancel: Option<CancelToken>,
    ) -> Result<GitHubPullRequestCreateResult, GitHubApiError>;
    /// A REST call.
    fn rest(&self, request: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError>;
    /// A GraphQL call.
    fn graphql(&self, request: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError>;
}

/// The app's own GitHub services, so every request keeps their credentials and rate limits.
pub struct GitHubServices {
    pub api: Arc<GitHubApi>,
    pub pull_requests: Arc<GitHubPullRequestService>,
    pub repositories: Arc<dyn RepositoryResolver>,
}

impl GitHubServices {
    /// Services that share `api`, with `reader` batching the pull request reads.
    pub fn new(
        api: Arc<GitHubApi>,
        reader: Arc<dyn PullRequestEntryReader>,
        repositories: Arc<dyn RepositoryResolver>,
    ) -> Self {
        let pull_requests = Arc::new(GitHubPullRequestService::new(GitHubPullRequestServiceOptions {
            reader,
            repositories: Arc::clone(&repositories),
            runner: None,
            resolve_binary: None,
            create_timeout_ms: None,
            max_buffer_bytes: None,
        }));
        Self { api, pull_requests, repositories }
    }
}

impl WorkspacePullRequestSource for GitHubServices {
    fn repository(&self, folder: &Path) -> LocalRepositoryResult {
        self.repositories.resolve(folder)
    }

    fn current(&self, folder: &Path, cancel: Option<CancelToken>) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        self.pull_requests.current_pull_request(folder, cancel, true)
    }

    fn create(
        &self,
        folder: &Path,
        input: &GitHubPullRequestCreateInput,
        cancel: Option<CancelToken>,
    ) -> Result<GitHubPullRequestCreateResult, GitHubApiError> {
        self.pull_requests.create_pull_request(folder, input, cancel)
    }

    fn rest(&self, request: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError> {
        self.api.rest(request)
    }

    fn graphql(&self, request: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError> {
        self.api.graphql(request)
    }
}

/// How a merge is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePullRequest {
    pub number: u64,
    /// The commit that was reviewed.
    pub expected_head: String,
    /// `merge`, `squash` or `rebase`.
    pub method: String,
    /// Turn on GitHub's auto-merge instead.
    pub auto: bool,
}

struct Repo {
    host: String,
    owner: String,
    name: String,
}

impl Repo {
    fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    fn is(&self, full_name: &str) -> bool {
        self.full_name().eq_ignore_ascii_case(full_name)
    }

    fn path(&self, rest: &str) -> String {
        format!("/repos/{}/{}/{rest}", segment(&self.owner), segment(&self.name))
    }

    fn variables(&self, number: u64) -> Value {
        json!({ "owner": self.owner, "name": self.name, "number": number })
    }
}

/// `encodeURIComponent` for an owner or repository name.
fn segment(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A bot that reviews code, rather than one that reports on a build.
fn is_review_bot(author: &Value) -> bool {
    let login = author.get("login").and_then(Value::as_str).unwrap_or_default().to_lowercase();
    let named_bot = login.strip_suffix("[bot]");
    !INFRA_BOTS.contains(&named_bot.unwrap_or(&login))
        && (named_bot.is_some() || author.get("__typename").and_then(Value::as_str) == Some("Bot"))
}

/// Every comment was read, and only review bots wrote them.
fn only_bots(comments: &Value) -> bool {
    let nodes = comments.get("nodes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    comments.pointer("/pageInfo/hasNextPage") != Some(&Value::Bool(true))
        && !nodes.is_empty()
        && nodes.iter().all(|comment| is_review_bot(&comment["author"]))
}

fn ok(result: Result<GitHubApiResult, GitHubApiError>, action: &str) -> Outcome {
    let result = result.map_err(|error| error.to_string())?;
    let kind = result.kind_str();
    let message = match result {
        GitHubApiResult::Ok { data, .. } => return Ok(data),
        GitHubApiResult::NotModified { .. } => return Err(format!("GitHub returned 304 for {action}.")),
        GitHubApiResult::RateLimited { message, .. }
        | GitHubApiResult::Unauthorized { message }
        | GitHubApiResult::NotFound { message, .. }
        | GitHubApiResult::Failed { message, .. }
        | GitHubApiResult::Unavailable { message, .. } => message,
    };
    Err(if message.is_empty() { format!("GitHub {action} failed ({kind}).") } else { message })
}

/// A mutation GitHub refused still comes back as "ok", with field errors beside null data.
fn mutated(result: Result<GitHubApiResult, GitHubApiError>, action: &str) -> Outcome<()> {
    if let Ok(GitHubApiResult::Ok { errors: Some(errors), .. }) = &result
        && let Some(first) = errors.first()
    {
        let message = first.message.clone();
        return Err(message.filter(|text| !text.is_empty()).unwrap_or_else(|| format!("GitHub {action} failed.")));
    }
    ok(result, action).map(drop)
}

/// The workflow run and job a check's link points at.
fn run_and_job(url: Option<&str>) -> (Option<u64>, Option<u64>) {
    static LINK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"/actions/runs/(\d+)(?:/job/(\d+))?").ok());
    let Some(found) = LINK.as_ref().zip(url).and_then(|(link, url)| link.captures(url)) else { return (None, None) };
    let id = |group: usize| found.get(group).and_then(|id| id.as_str().parse().ok());
    (id(1), id(2))
}

fn checks(checks: &[GitHubPullRequestCheck]) -> Vec<Value> {
    checks
        .iter()
        .map(|check| {
            let (run, job) = run_and_job(check.url.as_deref());
            let mut out = Map::new();
            out.insert("name".to_owned(), json!(check.name));
            out.insert("status".to_owned(), json!(check.status));
            put(&mut out, "jobId", job);
            put(&mut out, "runId", run);
            put(&mut out, "url", check.url.as_deref());
            Value::Object(out)
        })
        .collect()
}

fn put(out: &mut Map<String, Value>, name: &str, value: Option<impl Into<Value>>) {
    if let Some(value) = value {
        out.insert(name.to_owned(), value.into());
    }
}

/// The first `max` UTF-16 units.
fn excerpt(text: &str, max: usize) -> &str {
    let mut units = 0;
    let end = text.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > max
    });
    end.map_or(text, |(at, _)| &text[..at])
}

const READ: &str = "query ($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      id
      headRefOid
      reviewThreads(first: 40) {
        nodes {
          id
          isResolved
          path
          line
          comments(first: 50) { pageInfo { hasNextPage } nodes { body author { __typename login } } }
        }
      }
    }
  }
}";
const HEAD: &str = "query ($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id headRefOid } }
}";
const THREAD: &str = "query ($id: ID!) {
  node(id: $id) {
    __typename
    ... on PullRequestReviewThread {
      pullRequest { number repository { nameWithOwner } }
      comments(first: 100) { pageInfo { hasNextPage } nodes { author { __typename login } } }
    }
  }
}";
const REPLY: &str = "mutation ($threadId: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $threadId, body: $body }) { comment { id } }
}";
const RESOLVE: &str = "mutation ($threadId: ID!) {
  resolveReviewThread(input: { threadId: $threadId }) { thread { id isResolved } }
}";
const AUTO_MERGE: &str = "mutation ($prId: ID!, $method: PullRequestMergeMethod!, $sha: GitObjectID!) {
  enablePullRequestAutoMerge(input: { pullRequestId: $prId, mergeMethod: $method, expectedHeadOid: $sha }) {
    pullRequest { number }
  }
}";

/// The pull request of the branch checked out in one folder.
pub struct WorkspacePullRequest {
    folder: PathBuf,
    source: Arc<dyn WorkspacePullRequestSource>,
}

impl WorkspacePullRequest {
    /// For the repository in `folder`.
    pub fn new(folder: PathBuf, source: Arc<dyn WorkspacePullRequestSource>) -> Self {
        Self { folder, source }
    }

    fn repo(&self) -> Outcome<Repo> {
        match self.source.repository(&self.folder) {
            LocalRepositoryResult::Ok(repo) => Ok(Repo { host: repo.host, owner: repo.owner, name: repo.name }),
            LocalRepositoryResult::Err { message, .. } => Err(message),
        }
    }

    /// The branch's pull request and the repository it lives in.
    fn context(&self, cancel: Option<&CancelToken>) -> Outcome<(Repo, GitHubPullRequestSummary)> {
        let status = self.source.current(&self.folder, cancel.cloned()).map_err(|error| error.to_string())?;
        let pull_request =
            status.pull_request.filter(|_| status.availability == ChatPullRequestAvailability::Ready).ok_or_else(
                || status.message.unwrap_or_else(|| "No pull request found for the current branch.".to_owned()),
            )?;
        let named = pull_request_identity_from_summary(&pull_request).and_then(|identity| {
            let (owner, name) = identity.repository.split_once('/')?;
            Some(Repo { host: identity.host, owner: owner.to_owned(), name: name.to_owned() })
        });
        let repo = named.map_or_else(|| self.repo(), Ok)?;
        Ok((repo, pull_request))
    }

    fn graphql(
        &self,
        repo: &Repo,
        operation: &str,
        query: &str,
        variables: Value,
        cancel: Option<&CancelToken>,
    ) -> Result<GitHubApiResult, GitHubApiError> {
        self.source.graphql(GitHubGraphQlRequest {
            variables: Some(variables),
            interactive: true,
            cancel: cancel.cloned(),
            ..GitHubGraphQlRequest::new(repo.host.as_str(), operation, query)
        })
    }

    fn rest(
        &self,
        repo: &Repo,
        operation: &str,
        (method, path): (&str, &str),
        body: Option<Value>,
        cancel: Option<&CancelToken>,
    ) -> Result<GitHubApiResult, GitHubApiError> {
        self.source.rest(GitHubRestRequest {
            method: method.to_owned(),
            body,
            text: path.ends_with("/logs"),
            interactive: true,
            cancel: cancel.cloned(),
            ..GitHubRestRequest::get(repo.host.as_str(), operation, repo.path(path))
        })
    }

    /// `{ number, headSha, checksState?, checks }`.
    pub fn checks(&self, cancel: Option<&CancelToken>) -> Outcome {
        let (_, pr) = self.context(cancel)?;
        let mut out = Map::new();
        out.insert("number".to_owned(), json!(pr.number));
        out.insert("headSha".to_owned(), json!(pr.head_sha.unwrap_or_default()));
        put(&mut out, "checksState", pr.checks_state.map(|state| json!(state)));
        out.insert("checks".to_owned(), json!(checks(&pr.checks)));
        Ok(Value::Object(out))
    }

    /// The pull request, its checks and its review threads.
    pub fn read(&self, cancel: Option<&CancelToken>) -> Outcome {
        let (repo, pr) = self.context(cancel)?;
        let data =
            ok(self.graphql(&repo, "pr.tool.read", READ, repo.variables(pr.number), cancel), "pull request details")?;
        let node = &data["repository"]["pullRequest"];
        let threads = node["reviewThreads"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
        let threads: Vec<Value> = threads
            .iter()
            .map(|thread| {
                let first = &thread["comments"]["nodes"][0];
                let mut out = Map::new();
                out.insert("id".to_owned(), thread["id"].clone());
                put(&mut out, "path", thread["path"].as_str().filter(|path| !path.is_empty()));
                put(&mut out, "line", thread["line"].as_i64());
                out.insert("isResolved".to_owned(), thread["isResolved"].clone());
                put(&mut out, "authorLogin", first["author"]["login"].as_str().filter(|login| !login.is_empty()));
                out.insert("isBotAuthor".to_owned(), only_bots(&thread["comments"]).into());
                let body = first["body"].as_str().unwrap_or_default();
                out.insert("bodyExcerpt".to_owned(), excerpt(body, EXCERPT_CHARS).into());
                Value::Object(out)
            })
            .collect();
        let head = node["headRefOid"].as_str().map(str::to_owned).or(pr.head_sha).unwrap_or_default();
        let mut out = Map::new();
        out.insert("number".to_owned(), json!(pr.number));
        out.insert("title".to_owned(), json!(pr.title));
        out.insert("url".to_owned(), json!(pr.url));
        out.insert("state".to_owned(), json!(pr.state));
        out.insert("isDraft".to_owned(), json!(pr.is_draft == Some(true)));
        out.insert("headRefName".to_owned(), json!(pr.head_branch));
        out.insert("baseRefName".to_owned(), json!(pr.base_branch));
        out.insert("headSha".to_owned(), json!(head));
        put(&mut out, "mergeable", pr.mergeable);
        put(&mut out, "checksState", pr.checks_state.map(|state| json!(state)));
        out.insert("checks".to_owned(), json!(checks(&pr.checks)));
        out.insert("reviewThreads".to_owned(), json!(threads));
        Ok(Value::Object(out))
    }

    /// The end of a job's log.
    pub fn job_log(&self, job: u64, cancel: Option<&CancelToken>) -> Outcome<String> {
        let repo = self.repo()?;
        let path = format!("actions/jobs/{job}/logs");
        let log = ok(self.rest(&repo, "pr.tool.job_logs", ("GET", &path), None, cancel), "job logs")?;
        Ok(log.as_str().unwrap_or_default().to_owned())
    }

    /// Runs a workflow's failed jobs again, once it is known to be this pull request's.
    pub fn rerun_failed(&self, run: u64, cancel: Option<&CancelToken>) -> Outcome {
        let (repo, pr) = self.context(cancel)?;
        let known: HashSet<u64> = pr.checks.iter().filter_map(|check| run_and_job(check.url.as_deref()).0).collect();
        if !known.contains(&run) {
            let path = format!("actions/runs/{run}");
            let found = ok(
                self.rest(&repo, "pr.tool.rerun_verify", ("GET", &path), None, cancel),
                "workflow run verification",
            )?;
            let same_repo = found["repository"]["full_name"].as_str().is_none_or(|name| repo.is(name));
            let head = pr.head_sha.as_deref().filter(|head| !head.is_empty());
            let same_head = head.zip(found["head_sha"].as_str()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
            let listed = found["pull_requests"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["number"].as_u64() == Some(pr.number)));
            if !same_repo || !(same_head || listed) {
                return Err(format!(
                    "Workflow run {run} does not belong to current pull request #{} in \"{}\".",
                    pr.number,
                    repo.full_name()
                ));
            }
        }
        let path = format!("actions/runs/{run}/rerun-failed-jobs");
        ok(self.rest(&repo, "pr.tool.rerun_failed", ("POST", &path), None, cancel), "rerun failed jobs")?;
        Ok(json!({ "runId": run, "requested": true }))
    }

    /// `{ number, url, title }`.
    pub fn create(&self, input: &GitHubPullRequestCreateInput, cancel: Option<&CancelToken>) -> Outcome {
        let created = self.source.create(&self.folder, input, cancel.cloned()).map_err(|error| error.to_string())?;
        match created {
            GitHubPullRequestCreateResult::Created { pull_request } => {
                Ok(json!({ "number": pull_request.number, "url": pull_request.url, "title": pull_request.title }))
            }
            GitHubPullRequestCreateResult::Failed { message, .. }
            | GitHubPullRequestCreateResult::Unknown { message } => Err(message),
        }
    }

    /// Refuses a thread of another pull request, and one a person wrote in unless that was approved.
    fn check_thread(
        &self,
        repo: &Repo,
        number: u64,
        thread: &str,
        allow_human: bool,
        cancel: Option<&CancelToken>,
    ) -> Outcome<()> {
        let found = self.graphql(repo, "pr.tool.thread_check", THREAD, json!({ "id": thread }), cancel);
        let data = ok(found, "review thread inspection")?;
        let node = &data["node"];
        if node["__typename"] != "PullRequestReviewThread" {
            return Err(format!("Review thread \"{thread}\" was not found."));
        }
        let full_name = repo.full_name();
        if !node.pointer("/pullRequest/repository/nameWithOwner").and_then(Value::as_str).is_some_and(|it| repo.is(it))
        {
            return Err(format!("Review thread \"{thread}\" does not belong to repository \"{full_name}\"."));
        }
        if node["pullRequest"]["number"].as_u64() != Some(number) {
            return Err(format!(
                "Review thread \"{thread}\" does not belong to current pull request #{number} in \"{full_name}\"."
            ));
        }
        if !allow_human && !only_bots(&node["comments"]) {
            return Err("This review thread includes human participation. Re-invoke with isHumanThread: true for \
                        explicit human approval."
                .to_owned());
        }
        Ok(())
    }

    /// `{ threadId, replied }`.
    pub fn reply(&self, thread: &str, body: &str, allow_human: bool, cancel: Option<&CancelToken>) -> Outcome {
        let (repo, pr) = self.context(cancel)?;
        self.check_thread(&repo, pr.number, thread, allow_human, cancel)?;
        let variables = json!({ "threadId": thread, "body": body });
        mutated(self.graphql(&repo, "pr.tool.reply_thread", REPLY, variables, cancel), "reply to review thread")?;
        Ok(json!({ "threadId": thread, "replied": true }))
    }

    /// `{ threadId, resolved }`.
    pub fn resolve(&self, thread: &str, allow_human: bool, cancel: Option<&CancelToken>) -> Outcome {
        let (repo, pr) = self.context(cancel)?;
        self.check_thread(&repo, pr.number, thread, allow_human, cancel)?;
        let variables = json!({ "threadId": thread });
        mutated(self.graphql(&repo, "pr.tool.resolve_thread", RESOLVE, variables, cancel), "resolve review thread")?;
        Ok(json!({ "threadId": thread, "resolved": true }))
    }

    /// Merges the commit that was reviewed, or lets GitHub merge it once its checks pass.
    pub fn merge(&self, input: &MergePullRequest, cancel: Option<&CancelToken>) -> Outcome {
        let (repo, pr) = self.context(cancel)?;
        if input.number != pr.number {
            return Err(format!(
                "Pull request #{} does not match the current branch's pull request #{} in \"{}\".",
                input.number,
                pr.number,
                repo.full_name()
            ));
        }
        if input.auto {
            return self.auto_merge(&repo, pr.number, input, cancel);
        }
        let path = format!("pulls/{}/merge", pr.number);
        let body = json!({ "sha": input.expected_head, "merge_method": input.method });
        let merged = ok(self.rest(&repo, "pr.tool.merge", ("PUT", &path), Some(body), cancel), "merge pull request")?;
        let fallback = format!("Merged PR #{}.", pr.number);
        Ok(json!({
            "merged": merged["merged"] == true,
            "message": merged["message"].as_str().unwrap_or(&fallback),
        }))
    }

    fn auto_merge(&self, repo: &Repo, number: u64, input: &MergePullRequest, cancel: Option<&CancelToken>) -> Outcome {
        let short = |sha: &str| excerpt(sha, 12).to_owned();
        let data = ok(
            self.graphql(repo, "pr.tool.auto_merge_check", HEAD, repo.variables(number), cancel),
            "pull request head check",
        )?;
        let node = &data["repository"]["pullRequest"];
        let head = node["headRefOid"].as_str().ok_or_else(|| format!("Pull request #{number} was not found."))?;
        if !head.eq_ignore_ascii_case(&input.expected_head) {
            return Err(format!(
                "Head commit changed ({} !== {}). Review the new commit before enabling auto-merge.",
                short(head),
                short(&input.expected_head)
            ));
        }
        let method = match input.method.as_str() {
            "rebase" => "REBASE",
            "merge" => "MERGE",
            _ => "SQUASH",
        };
        let variables = json!({ "prId": node["id"], "method": method, "sha": input.expected_head });
        mutated(self.graphql(repo, "pr.tool.enable_auto_merge", AUTO_MERGE, variables, cancel), "enable auto-merge")?;
        Ok(json!({
            "merged": false,
            "autoMergeEnabled": true,
            "message": format!("Enabled GitHub auto-merge on PR #{number} pinned to {}.", short(&input.expected_head)),
        }))
    }
}
