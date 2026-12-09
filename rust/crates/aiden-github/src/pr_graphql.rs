//! GraphQL documents for pull request reads.
//!
//! Port of `main/services/github/github-pull-request-graphql.ts`.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::api::{
    CancelToken, GitHubApi, GitHubApiError, GitHubApiResult, GitHubGraphQlFieldError, GitHubGraphQlRequest,
};
use crate::chat_pull_requests::normalize_github_repository_identity;
use crate::credentials::GitHubCredentialMissingReason;
use crate::pr_parse::{GitHubPullRequestSummary, GitHubRepositoryRef, bounded_string, parse_raw_pull_request};

pub const BRANCH_LOOKUP_LIMIT: usize = 30;

pub const PULL_REQUEST_FRAGMENT: &str = r#"fragment AidenPullRequest on PullRequest {
  number title url state isDraft headRefName baseRefName headRefOid
  author { login } reviewDecision mergeable updatedAt
  headRepositoryOwner { login }
  commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 100) { pageInfo { hasNextPage } nodes {
    __typename
    ... on CheckRun { name status conclusion detailsUrl startedAt completedAt checkSuite { workflowRun { workflow { name } } } }
    ... on StatusContext { context state description targetUrl createdAt }
  } } } } } }
}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestListState {
    Open,
    Closed,
    Merged,
}

impl PullRequestListState {
    pub fn as_graphql(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Closed => "CLOSED",
            Self::Merged => "MERGED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestQueryEntry {
    Number { owner: String, name: String, number: u64 },
    Head { owner: String, name: String, head_branch: String },
    List { owner: String, name: String, states: Vec<PullRequestListState>, first: usize },
    Repository { owner: String, name: String },
}

impl PullRequestQueryEntry {
    pub fn owner(&self) -> &str {
        match self {
            Self::Number { owner, .. }
            | Self::Head { owner, .. }
            | Self::List { owner, .. }
            | Self::Repository { owner, .. } => owner,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Number { name, .. }
            | Self::Head { name, .. }
            | Self::List { name, .. }
            | Self::Repository { name, .. } => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestHeadSummary {
    pub summary: GitHubPullRequestSummary,
    pub head_owner: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestEntryResult {
    Ok { repository: GitHubRepositoryRef, pull_requests: Vec<PullRequestHeadSummary> },
    NotFound { message: String },
    RateLimited { retry_at: Option<i64>, message: String, sent: bool },
    Unauthorized { message: String },
    Failed { status: Option<u16>, message: String },
    Unavailable { reason: GitHubCredentialMissingReason, message: String },
}

impl PullRequestEntryResult {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Ok { .. } => "ok",
            Self::NotFound { .. } => "not-found",
            Self::RateLimited { .. } => "rate-limited",
            Self::Unauthorized { .. } => "unauthorized",
            Self::Failed { .. } => "failed",
            Self::Unavailable { .. } => "unavailable",
        }
    }
}

pub fn pull_request_entry_key(host: &str, entry: &PullRequestQueryEntry) -> String {
    let repository = format!("{}/{}/{}", host, entry.owner().to_lowercase(), entry.name().to_lowercase());
    match entry {
        PullRequestQueryEntry::Number { number, .. } => format!("{repository}#{number}"),
        PullRequestQueryEntry::Head { head_branch, .. } => format!("{repository}@{head_branch}"),
        PullRequestQueryEntry::List { states, first, .. } => {
            let joined: Vec<&str> = states.iter().map(|s| s.as_graphql()).collect();
            format!("{repository}?{}:{first}", joined.join(","))
        }
        PullRequestQueryEntry::Repository { .. } => repository,
    }
}

pub struct PullRequestDocument {
    pub query: String,
    pub variables: Value,
}

pub fn build_pull_request_document(entries: &[PullRequestQueryEntry]) -> PullRequestDocument {
    let mut declarations = Vec::new();
    let mut fields = Vec::new();
    let mut variables = Map::new();
    let mut needs_fragment = false;
    for (index, entry) in entries.iter().enumerate() {
        declarations.push(format!("$o{index}: String!"));
        declarations.push(format!("$n{index}: String!"));
        variables.insert(format!("o{index}"), json!(entry.owner()));
        variables.insert(format!("n{index}"), json!(entry.name()));
        let field_part = match entry {
            PullRequestQueryEntry::Number { number, .. } => {
                declarations.push(format!("$p{index}: Int!"));
                variables.insert(format!("p{index}"), json!(number));
                needs_fragment = true;
                format!("pullRequest(number: $p{index}) {{ ...AidenPullRequest }}")
            }
            PullRequestQueryEntry::Head { head_branch, .. } => {
                declarations.push(format!("$h{index}: String!"));
                variables.insert(format!("h{index}"), json!(head_branch));
                needs_fragment = true;
                format!(
                    "pullRequests(headRefName: $h{index}, first: {BRANCH_LOOKUP_LIMIT}, states: [OPEN, CLOSED, MERGED], orderBy: {{ field: CREATED_AT, direction: DESC }}) {{ nodes {{ ...AidenPullRequest }} }}"
                )
            }
            PullRequestQueryEntry::List { states, first, .. } => {
                declarations.push(format!("$s{index}: [PullRequestState!]"));
                declarations.push(format!("$f{index}: Int!"));
                let st: Vec<&str> = states.iter().map(|s| s.as_graphql()).collect();
                variables.insert(format!("s{index}"), json!(st));
                variables.insert(format!("f{index}"), json!(first));
                needs_fragment = true;
                format!(
                    "pullRequests(states: $s{index}, first: $f{index}, orderBy: {{ field: UPDATED_AT, direction: DESC }}) {{ nodes {{ ...AidenPullRequest }} }}"
                )
            }
            PullRequestQueryEntry::Repository { .. } => String::new(),
        };
        fields
            .push(format!("e{index}: repository(owner: $o{index}, name: $n{index}) {{ nameWithOwner {field_part} }}"));
    }
    let fragment = if needs_fragment { format!("\n{PULL_REQUEST_FRAGMENT}") } else { String::new() };
    let query = format!("query AidenPullRequests({}) {{ {} }}{fragment}", declarations.join(", "), fields.join(" "));
    PullRequestDocument { query, variables: Value::Object(variables) }
}

fn check_node(node: &Value) -> Option<Value> {
    let obj = node.as_object()?;
    if obj.get("__typename").and_then(Value::as_str) == Some("StatusContext") {
        return Some(json!({
            "context": obj.get("context"),
            "state": obj.get("state"),
            "description": obj.get("description"),
            "targetUrl": obj.get("targetUrl"),
            "startedAt": obj.get("createdAt"),
        }));
    }
    let workflow_name = obj
        .get("checkSuite")
        .and_then(|s| s.get("workflowRun"))
        .and_then(|r| r.get("workflow"))
        .and_then(|w| w.get("name"));
    Some(json!({
        "name": obj.get("name"),
        "status": obj.get("status"),
        "conclusion": obj.get("conclusion"),
        "detailsUrl": obj.get("detailsUrl"),
        "startedAt": obj.get("startedAt"),
        "completedAt": obj.get("completedAt"),
        "workflowName": workflow_name,
    }))
}

fn rollup_payload(node: &Map<String, Value>) -> Value {
    let last_commit = node
        .get("commits")
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|n| n.get("commit"));
    let rollup = last_commit.and_then(|c| c.get("statusCheckRollup"));
    let contexts = rollup.and_then(|r| r.get("contexts"));
    let nodes: Vec<Value> = contexts
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(check_node).collect())
        .unwrap_or_default();
    let mut ctx_obj = Map::new();
    if let Some(page_info) = contexts.and_then(|c| c.get("pageInfo")).filter(|v| v.is_object()) {
        ctx_obj.insert("pageInfo".into(), page_info.clone());
    }
    ctx_obj.insert("nodes".into(), Value::Array(nodes));
    let mut out = Map::new();
    if let Some(state) = rollup.and_then(|r| r.get("state")).and_then(Value::as_str) {
        out.insert("state".into(), Value::String(state.to_owned()));
    }
    out.insert("contexts".into(), Value::Object(ctx_obj));
    Value::Object(out)
}

pub fn pull_request_from_graphql(node: &Value) -> Result<PullRequestHeadSummary, String> {
    let Some(obj) = node.as_object() else {
        return Err("GitHub returned an invalid pull request response.".into());
    };
    let mut augmented = obj.clone();
    augmented.insert("statusCheckRollup".into(), rollup_payload(obj));
    let summary = parse_raw_pull_request(&Value::Object(augmented))?;
    let head_owner =
        obj.get("headRepositoryOwner").and_then(|o| bounded_string(o.get("login"), 128)).map(|s| s.to_lowercase());
    Ok(PullRequestHeadSummary { summary, head_owner })
}

fn entry_from_data(
    host: &str,
    entry: &PullRequestQueryEntry,
    value: Option<&Value>,
    errors: &[&GitHubGraphQlFieldError],
) -> PullRequestEntryResult {
    let message = errors.first().and_then(|e| e.message.clone());
    let missing = !errors.is_empty() && errors.iter().all(|e| e.r#type.as_deref() == Some("NOT_FOUND"));
    let Some(obj) = value.and_then(Value::as_object) else {
        if missing || errors.is_empty() {
            return PullRequestEntryResult::NotFound {
                message: message
                    .unwrap_or_else(|| format!("GitHub could not find {}/{}.", entry.owner(), entry.name())),
            };
        }
        return PullRequestEntryResult::Failed {
            status: None,
            message: message.unwrap_or_else(|| "GitHub could not read the repository.".into()),
        };
    };
    let name_with_owner = obj
        .get("nameWithOwner")
        .and_then(Value::as_str)
        .and_then(normalize_github_repository_identity)
        .unwrap_or_else(|| format!("{}/{}", entry.owner(), entry.name()).to_lowercase());
    let repository = GitHubRepositoryRef { host: host.to_owned(), name_with_owner: name_with_owner.clone() };
    match entry {
        PullRequestQueryEntry::Repository { .. } => {
            PullRequestEntryResult::Ok { repository, pull_requests: Vec::new() }
        }
        PullRequestQueryEntry::Number { number, .. } => {
            let Some(pr_val) = obj.get("pullRequest").filter(|v| v.is_object()) else {
                return if missing || errors.is_empty() {
                    PullRequestEntryResult::NotFound {
                        message: message.unwrap_or_else(|| {
                            format!("GitHub could not find pull request #{number} in {name_with_owner}.")
                        }),
                    }
                } else {
                    PullRequestEntryResult::Failed {
                        status: None,
                        message: message.unwrap_or_else(|| "GitHub could not read the pull request.".into()),
                    }
                };
            };
            match pull_request_from_graphql(pr_val) {
                Ok(pr) => PullRequestEntryResult::Ok { repository, pull_requests: vec![pr] },
                Err(msg) => PullRequestEntryResult::Failed { status: None, message: msg },
            }
        }
        PullRequestQueryEntry::Head { .. } | PullRequestQueryEntry::List { .. } => {
            let Some(nodes) = obj.get("pullRequests").and_then(|p| p.get("nodes")).and_then(Value::as_array) else {
                return PullRequestEntryResult::Failed {
                    status: None,
                    message: message.unwrap_or_else(|| "GitHub could not list pull requests.".into()),
                };
            };
            let mut prs = Vec::new();
            for node in nodes.iter().filter(|n| n.is_object()) {
                match pull_request_from_graphql(node) {
                    Ok(pr) => prs.push(pr),
                    Err(msg) => return PullRequestEntryResult::Failed { status: None, message: msg },
                }
            }
            PullRequestEntryResult::Ok { repository, pull_requests: prs }
        }
    }
}

pub fn pull_request_entry_results(
    host: &str,
    entries: &[PullRequestQueryEntry],
    result: &GitHubApiResult,
) -> Vec<PullRequestEntryResult> {
    match result {
        GitHubApiResult::Ok { data, errors, .. } => {
            let Some(map) = data.as_object() else {
                return entries
                    .iter()
                    .map(|_| PullRequestEntryResult::NotFound { message: "GitHub returned no data.".into() })
                    .collect();
            };
            let errs = errors.as_deref().unwrap_or(&[]);
            entries
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    let alias = format!("e{i}");
                    let alias_errs: Vec<&GitHubGraphQlFieldError> = errs
                        .iter()
                        .filter(|e| {
                            e.path.as_ref().and_then(|p| p.first()).and_then(Value::as_str) == Some(alias.as_str())
                        })
                        .collect();
                    entry_from_data(host, entry, map.get(&alias), &alias_errs)
                })
                .collect()
        }
        GitHubApiResult::NotFound { message, data, errors } => {
            let Some(map) = data.as_ref().and_then(Value::as_object) else {
                return entries.iter().map(|_| PullRequestEntryResult::NotFound { message: message.clone() }).collect();
            };
            let errs = errors.as_deref().unwrap_or(&[]);
            entries
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    let alias = format!("e{i}");
                    let alias_errs: Vec<&GitHubGraphQlFieldError> = errs
                        .iter()
                        .filter(|e| {
                            e.path.as_ref().and_then(|p| p.first()).and_then(Value::as_str) == Some(alias.as_str())
                        })
                        .collect();
                    entry_from_data(host, entry, map.get(&alias), &alias_errs)
                })
                .collect()
        }
        GitHubApiResult::RateLimited { retry_at, message, sent } => entries
            .iter()
            .map(|_| PullRequestEntryResult::RateLimited { retry_at: *retry_at, message: message.clone(), sent: *sent })
            .collect(),
        GitHubApiResult::Unauthorized { message } => {
            entries.iter().map(|_| PullRequestEntryResult::Unauthorized { message: message.clone() }).collect()
        }
        GitHubApiResult::Failed { status, message } => entries
            .iter()
            .map(|_| PullRequestEntryResult::Failed { status: *status, message: message.clone() })
            .collect(),
        GitHubApiResult::Unavailable { reason, message } => entries
            .iter()
            .map(|_| PullRequestEntryResult::Unavailable { reason: *reason, message: message.clone() })
            .collect(),
        GitHubApiResult::NotModified { .. } => entries
            .iter()
            .map(|_| PullRequestEntryResult::Failed {
                status: None,
                message: "GitHub returned an unexpected response.".into(),
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct PullRequestReadOptions {
    pub operation: String,
    pub interactive: bool,
    pub cancel: Option<CancelToken>,
    pub version: Option<String>,
    pub fresh: bool,
}

pub trait PullRequestEntryReader: Send + Sync {
    fn read(
        &self,
        host: &str,
        entry: PullRequestQueryEntry,
        options: PullRequestReadOptions,
    ) -> Result<PullRequestEntryResult, GitHubApiError>;
}

pub struct DirectPullRequestReader {
    api: Arc<GitHubApi>,
}

impl DirectPullRequestReader {
    pub fn new(api: Arc<GitHubApi>) -> Self {
        Self { api }
    }
}

impl PullRequestEntryReader for DirectPullRequestReader {
    fn read(
        &self,
        host: &str,
        entry: PullRequestQueryEntry,
        options: PullRequestReadOptions,
    ) -> Result<PullRequestEntryResult, GitHubApiError> {
        let doc = build_pull_request_document(std::slice::from_ref(&entry));
        let mut req = GitHubGraphQlRequest::new(host, options.operation, doc.query);
        req.variables = Some(doc.variables);
        req.interactive = options.interactive;
        req.cancel = options.cancel;
        let res = self.api.graphql(req)?;
        Ok(pull_request_entry_results(host, &[entry], &res)
            .into_iter()
            .next()
            .unwrap_or(PullRequestEntryResult::Failed { status: None, message: "Empty response.".into() }))
    }
}
