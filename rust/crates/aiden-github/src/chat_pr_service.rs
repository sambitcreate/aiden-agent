//! Chat <-> pull request orchestration.
//!
//! Port of `main/services/chat-pull-request-service.ts`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use serde_json::Value;
use uuid::Uuid;

use crate::api::GitHubApiError;
use crate::chat_pull_requests::{
    ChatPullRequestAvailability, ChatPullRequestCreateCandidate, ChatPullRequestCreateIntent,
    ChatPullRequestCurrentReason, ChatPullRequestLink, ChatPullRequestPendingCreate, ChatPullRequestRef,
    ChatPullRequestSnapshot, ChatPullRequestSource, ChatPullRequestState, ChatPullRequestView, ChatSidebarPullRequests,
    canonical_github_pull_request_url, is_safe_chat_pull_request_chat_id, parse_expected_head_sha,
    parse_github_pull_request_url, parse_pull_request_repository, pull_request_ref_key,
};
use crate::current_resolver::{PullRequestResolverContext, pull_request_view_from_link, resolve_current_pull_request};
use crate::pr_parse::{GitHubPullRequestSummary, pull_request_identity_from_summary};
use crate::pr_service::{
    GitHubPullRequestCreateInput, GitHubPullRequestCreateResult, GitHubPullRequestService, GitHubPullRequestStatus,
    GitHubRepositoryStatus, ListPullRequestsOptions,
};
use crate::reconciliation::{
    GitHubPullRequestListStatus, PullRequestCreateReconciliation, ReconciliationGitHub, intent_matches_ref,
    matches_create_intent, reconcile_pull_request_create,
};
use crate::store::ChatPullRequestStore;

#[derive(Debug, Clone, Default)]
pub struct GitInfoLike {
    pub is_repo: bool,
    pub branch: Option<String>,
    pub has_remote: Option<bool>,
}

pub trait GitHubAccessForPullRequests: ReconciliationGitHub + Send + Sync {
    fn resolve_repository(
        &self,
        cwd: &Path,
        repository: Option<&str>,
    ) -> Result<GitHubRepositoryStatus, GitHubApiError>;
    fn get_pull_request(
        &self,
        cwd: &Path,
        repo_selector: &str,
        number: u64,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError>;
    fn get_pull_request_by_url(
        &self,
        cwd: &Path,
        url: &str,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError>;
    fn find_for_branch_interactive(
        &self,
        cwd: &Path,
        branch: &str,
        repository: Option<&str>,
        interactive: bool,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError>;
    fn list_pull_requests(
        &self,
        cwd: &Path,
        options: ListPullRequestsOptions,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError>;
    fn create_pull_request(
        &self,
        cwd: &Path,
        input: &GitHubPullRequestCreateInput,
    ) -> Result<GitHubPullRequestCreateResult, GitHubApiError>;
    fn current_pull_request(&self, cwd: &Path) -> Result<GitHubPullRequestStatus, GitHubApiError>;
}

impl GitHubAccessForPullRequests for GitHubPullRequestService {
    fn resolve_repository(
        &self,
        cwd: &Path,
        repository: Option<&str>,
    ) -> Result<GitHubRepositoryStatus, GitHubApiError> {
        GitHubPullRequestService::resolve_repository(self, cwd, None, repository, false)
    }
    fn get_pull_request(
        &self,
        cwd: &Path,
        repo_selector: &str,
        number: u64,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        GitHubPullRequestService::get_pull_request(self, cwd, repo_selector, number, None, interactive)
    }
    fn get_pull_request_by_url(
        &self,
        cwd: &Path,
        url: &str,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        GitHubPullRequestService::get_pull_request_by_url(self, cwd, url, None, interactive)
    }
    fn find_for_branch_interactive(
        &self,
        cwd: &Path,
        branch: &str,
        repository: Option<&str>,
        interactive: bool,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError> {
        GitHubPullRequestService::find_for_branch_with_options(self, cwd, branch, None, repository, interactive)
    }
    fn list_pull_requests(
        &self,
        cwd: &Path,
        options: ListPullRequestsOptions,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError> {
        GitHubPullRequestService::list_pull_requests(self, cwd, options, None)
    }
    fn create_pull_request(
        &self,
        cwd: &Path,
        input: &GitHubPullRequestCreateInput,
    ) -> Result<GitHubPullRequestCreateResult, GitHubApiError> {
        GitHubPullRequestService::create_pull_request(self, cwd, input, None)
    }
    fn current_pull_request(&self, cwd: &Path) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        GitHubPullRequestService::current_pull_request(self, cwd, None, false)
    }
}

pub type GitInfoFn = Arc<dyn Fn(&Path) -> Option<GitInfoLike> + Send + Sync>;
pub type ChatWorkspaceIdFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type WorkspaceFolderFn = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;
pub type OnChangedFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct ChatPullRequestServiceDeps {
    pub store: ChatPullRequestStore,
    pub github: Arc<dyn GitHubAccessForPullRequests>,
    pub git_info: GitInfoFn,
    pub chat_workspace_id: ChatWorkspaceIdFn,
    pub workspace_folder_path: WorkspaceFolderFn,
    pub on_changed: Option<OnChangedFn>,
    pub clock: Option<Arc<dyn Clock>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPullRequestListResult {
    pub links: Vec<ChatPullRequestView>,
    pub rate_limited_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPullRequestCurrentResult {
    pub pull_request: Option<ChatPullRequestView>,
    pub reason: ChatPullRequestCurrentReason,
    pub message: Option<String>,
    pub rate_limited_until: Option<i64>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPullRequestLinkResult {
    Ok { pull_request: ChatPullRequestView },
    Err { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPullRequestCandidatesResult {
    pub availability: ChatPullRequestAvailability,
    pub message: Option<String>,
    pub retry_at: Option<i64>,
    pub pull_requests: Vec<ChatPullRequestView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPullRequestDetectResult {
    pub availability: ChatPullRequestAvailability,
    pub message: Option<String>,
    pub retry_at: Option<i64>,
    pub matches: Vec<ChatPullRequestView>,
    pub refreshed: Vec<ChatPullRequestView>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPullRequestCreateOutcome {
    Created { pull_request: ChatPullRequestView },
    Failed { message: String },
    Pending { message: String },
    Ambiguous { candidates: Vec<ChatPullRequestCreateCandidate> },
}

#[derive(Debug, Clone)]
pub struct DetectAfterPushInput {
    pub workspace_id: String,
    pub head_branch: String,
    pub expected_head_sha: Option<Value>,
    pub repository: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct CreatePullRequestInput {
    pub workspace_id: String,
    pub title: String,
    pub body: Option<String>,
    pub base_branch: String,
    pub head_branch: String,
    pub expected_head_sha: Option<Value>,
    pub repository: Option<Value>,
    pub draft: bool,
}

fn snapshot_changed(previous: Option<&ChatPullRequestSnapshot>, next: &ChatPullRequestSnapshot) -> bool {
    let Some(prev) = previous else {
        return true;
    };
    prev.title != next.title
        || prev.state != next.state
        || prev.is_draft != next.is_draft
        || prev.head_branch != next.head_branch
        || prev.base_branch != next.base_branch
        || prev.head_sha != next.head_sha
        || prev.author != next.author
        || prev.review_decision != next.review_decision
        || prev.mergeable != next.mergeable
        || prev.checks_state != next.checks_state
}

fn snapshot_from_summary(summary: &GitHubPullRequestSummary, now_ms: i64) -> ChatPullRequestSnapshot {
    ChatPullRequestSnapshot {
        title: summary.title.clone(),
        state: summary.state,
        is_draft: summary.is_draft,
        head_branch: summary.head_branch.clone(),
        base_branch: summary.base_branch.clone(),
        head_sha: summary.head_sha.clone(),
        author: summary.author.clone(),
        review_decision: Some(summary.review_decision),
        mergeable: Some(summary.mergeable),
        checks_state: Some(summary.checks_state),
        synced_at: now_ms.max(1),
    }
}

fn view_from_summary(
    summary: &GitHubPullRequestSummary,
    linked: bool,
    source: Option<ChatPullRequestSource>,
    linked_at: Option<i64>,
    now_ms: i64,
) -> ChatPullRequestView {
    let identity = pull_request_identity_from_summary(summary);
    ChatPullRequestView {
        host: identity.as_ref().map_or_else(|| "github.com".into(), |i| i.host.clone()),
        repository: identity.as_ref().map_or_default(|i| i.repository.clone()),
        number: summary.number,
        url: summary.url.clone(),
        linked,
        source,
        linked_at,
        title: Some(summary.title.clone()),
        state: Some(summary.state),
        is_draft: summary.is_draft,
        head_branch: Some(summary.head_branch.clone()),
        base_branch: Some(summary.base_branch.clone()),
        head_sha: summary.head_sha.clone(),
        author: summary.author.clone(),
        review_decision: Some(summary.review_decision),
        mergeable: Some(summary.mergeable),
        checks_state: Some(summary.checks_state),
        synced_at: Some(now_ms.max(1)),
    }
}

fn repo_selector(host: &str, repository: &str) -> String {
    if host == "github.com" { repository.to_owned() } else { format!("{host}/{repository}") }
}

struct ChatContext {
    folder_path: Option<PathBuf>,
    branch: Option<String>,
    host: Option<String>,
    repository: Option<String>,
}

pub struct ChatPullRequestService {
    deps: ChatPullRequestServiceDeps,
    clock: Arc<dyn Clock>,
}

impl ChatPullRequestService {
    pub fn new(deps: ChatPullRequestServiceDeps) -> Self {
        let clock = deps.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
        Self { deps, clock }
    }

    fn chat_context(&self, chat_id: &str, workspace_id_override: Option<&str>) -> ChatContext {
        let workspace_id = workspace_id_override.map(str::to_owned).or_else(|| (self.deps.chat_workspace_id)(chat_id));
        let Some(folder_path) = workspace_id.and_then(|id| (self.deps.workspace_folder_path)(&id)) else {
            return ChatContext { folder_path: None, branch: None, host: None, repository: None };
        };
        let info = (self.deps.git_info)(&folder_path);
        let repo = self.deps.github.resolve_repository(&folder_path, None).ok();
        let mut branch = info.filter(|i| i.is_repo).and_then(|i| i.branch);
        let mut host = None;
        let mut repository = None;
        if let Some(r) = repo
            && r.availability == ChatPullRequestAvailability::Ready
            && let Some(ref_repo) = r.repository
        {
            host = Some(ref_repo.host);
            repository = Some(ref_repo.name_with_owner);
            if let Some(hb) = r.head_branch {
                branch = Some(hb);
            }
        }
        ChatContext { folder_path: Some(folder_path), branch, host, repository }
    }

    fn cwd_for(&self, chat_id: &str) -> PathBuf {
        (self.deps.chat_workspace_id)(chat_id).and_then(|id| (self.deps.workspace_folder_path)(&id)).unwrap_or_else(
            || EnvSnapshot::capture(["HOME"]).get("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/")),
        )
    }

    fn notify(&self, chat_id: &str) {
        if let Some(cb) = &self.deps.on_changed {
            cb(chat_id);
        }
    }

    pub fn list(&self, chat_id: &str) -> Result<ChatPullRequestListResult, String> {
        let mut links = self.deps.store.list(chat_id).map_err(|e| e.to_string())?;
        links.sort_by_key(|a| std::cmp::Reverse(a.linked_at));
        Ok(ChatPullRequestListResult {
            links: links.iter().map(pull_request_view_from_link).collect(),
            rate_limited_until: None,
        })
    }

    pub fn current(&self, chat_id: &str) -> Result<ChatPullRequestCurrentResult, String> {
        let links = self.deps.store.list(chat_id).map_err(|e| e.to_string())?;
        let ctx = self.chat_context(chat_id, None);
        let mut resolver_ctx = PullRequestResolverContext {
            host: ctx.host,
            repository: ctx.repository,
            branch: ctx.branch.clone(),
            discovered: None,
        };
        let mut message = None;
        let mut rate_limited_until = None;
        if let (Some(folder), Some(_branch)) = (&ctx.folder_path, &ctx.branch)
            && let Ok(discovered) = self.deps.github.current_pull_request(folder)
        {
            let dismissed = self.deps.store.list_dismissed(chat_id).map_err(|e| e.to_string())?;
            let identity = discovered.pull_request.as_ref().and_then(pull_request_identity_from_summary);
            if discovered.availability == ChatPullRequestAvailability::Ready
                && let Some(pr) = &discovered.pull_request
                && let Some(ident) = identity
                && !dismissed.iter().any(|r| {
                    pull_request_ref_key(r)
                        == pull_request_ref_key(&ChatPullRequestRef {
                            host: ident.host.clone(),
                            repository: ident.repository.clone(),
                            number: ident.number,
                        })
                })
            {
                resolver_ctx.discovered = Some(view_from_summary(pr, false, None, None, self.clock.now_ms()));
            } else if discovered.availability != ChatPullRequestAvailability::NoPullRequest {
                message = discovered.message;
                if discovered.availability == ChatPullRequestAvailability::RateLimited {
                    rate_limited_until = discovered.retry_at;
                }
            }
        }
        let resolved = resolve_current_pull_request(&links, &resolver_ctx);
        Ok(ChatPullRequestCurrentResult {
            pull_request: resolved.pull_request,
            reason: resolved.reason,
            message,
            rate_limited_until,
        })
    }

    pub fn sidebar(&self, chat_ids: &[String]) -> HashMap<String, ChatSidebarPullRequests> {
        let mut result = HashMap::new();
        for chat_id in chat_ids {
            let links = self.deps.store.list(chat_id).unwrap_or_default();
            let dismissed: Vec<String> =
                self.deps.store.list_dismissed(chat_id).unwrap_or_default().iter().map(pull_request_ref_key).collect();
            let pr = resolve_current_pull_request(&links, &PullRequestResolverContext::default()).pull_request;
            if pr.is_some() || !dismissed.is_empty() {
                result.insert(chat_id.clone(), ChatSidebarPullRequests { pull_request: pr, dismissed });
            }
        }
        result
    }

    pub fn link(&self, chat_id: &str, url: &str) -> Result<ChatPullRequestLinkResult, String> {
        if parse_github_pull_request_url(url).is_none() {
            return Ok(ChatPullRequestLinkResult::Err {
                message: "That is not a valid GitHub pull request URL.".into(),
            });
        }
        let cwd = self.cwd_for(chat_id);
        let status = match self.deps.github.get_pull_request_by_url(&cwd, url, true) {
            Ok(s) => s,
            Err(e) => return Ok(ChatPullRequestLinkResult::Err { message: e.to_string() }),
        };
        if status.availability != ChatPullRequestAvailability::Ready {
            return Ok(ChatPullRequestLinkResult::Err {
                message: status.message.unwrap_or_else(|| "The pull request could not be found on GitHub.".into()),
            });
        }
        let Some(pr) = status.pull_request else {
            return Ok(ChatPullRequestLinkResult::Err {
                message: status.message.unwrap_or_else(|| "The pull request could not be found on GitHub.".into()),
            });
        };
        self.link_summary(chat_id, &pr, ChatPullRequestSource::Manual, None)
    }

    pub fn link_existing(
        &self,
        chat_id: &str,
        pr_ref: &ChatPullRequestRef,
        source: ChatPullRequestSource,
    ) -> Result<ChatPullRequestLinkResult, String> {
        let cwd = self.cwd_for(chat_id);
        let status = match self.deps.github.get_pull_request(
            &cwd,
            &repo_selector(&pr_ref.host, &pr_ref.repository),
            pr_ref.number,
            true,
        ) {
            Ok(s) => s,
            Err(e) => return Ok(ChatPullRequestLinkResult::Err { message: e.to_string() }),
        };
        if status.availability != ChatPullRequestAvailability::Ready {
            return Ok(ChatPullRequestLinkResult::Err {
                message: status.message.unwrap_or_else(|| "The pull request could not be read from GitHub.".into()),
            });
        }
        let Some(pr) = status.pull_request else {
            return Ok(ChatPullRequestLinkResult::Err {
                message: status.message.unwrap_or_else(|| "The pull request could not be read from GitHub.".into()),
            });
        };
        self.link_summary(chat_id, &pr, source, None)
    }

    fn link_summary(
        &self,
        chat_id: &str,
        summary: &GitHubPullRequestSummary,
        source: ChatPullRequestSource,
        operation_id: Option<&str>,
    ) -> Result<ChatPullRequestLinkResult, String> {
        let Some(identity) = pull_request_identity_from_summary(summary) else {
            return Ok(ChatPullRequestLinkResult::Err {
                message: "GitHub did not report a canonical pull request URL.".into(),
            });
        };
        let now = self.clock.now_ms().max(1);
        let pr_ref = ChatPullRequestRef {
            host: identity.host.clone(),
            repository: identity.repository.clone(),
            number: identity.number,
        };
        let url = if identity.url.is_empty() { canonical_github_pull_request_url(&pr_ref) } else { identity.url };
        let link = ChatPullRequestLink {
            host: identity.host,
            repository: identity.repository,
            number: identity.number,
            url,
            source,
            linked_at: now,
            snapshot: Some(snapshot_from_summary(summary, now)),
        };
        let saved = self.deps.store.link(chat_id, &link, operation_id).map_err(|e| e.to_string())?;
        self.notify(chat_id);
        Ok(ChatPullRequestLinkResult::Ok { pull_request: pull_request_view_from_link(&saved) })
    }

    pub fn unlink(&self, chat_id: &str, pr_ref: &ChatPullRequestRef) -> Result<bool, String> {
        let removed = self.deps.store.unlink(chat_id, pr_ref).map_err(|e| e.to_string())?;
        if removed {
            self.notify(chat_id);
        }
        Ok(removed)
    }

    pub fn refresh(
        &self,
        chat_id: &str,
        target_ref: Option<&ChatPullRequestRef>,
    ) -> Result<ChatPullRequestListResult, String> {
        let links = self.deps.store.list(chat_id).map_err(|e| e.to_string())?;
        let targets: Vec<ChatPullRequestLink> = match target_ref {
            Some(r) => {
                let key = pull_request_ref_key(r);
                links.into_iter().filter(|l| pull_request_ref_key(&l.pr_ref()) == key).collect()
            }
            None => links,
        };
        let cwd = self.cwd_for(chat_id);
        // Issue reads concurrently so BatchedPullRequestReader answers them in one GraphQL batch.
        let statuses: Vec<Result<GitHubPullRequestStatus, GitHubApiError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = targets
                .iter()
                .map(|link| {
                    let gh = Arc::clone(&self.deps.github);
                    let cwd_ref = &cwd;
                    let sel = repo_selector(&link.host, &link.repository);
                    let num = link.number;
                    scope.spawn(move || gh.get_pull_request(cwd_ref, &sel, num, true))
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap_or(Err(GitHubApiError::Aborted))).collect()
        });

        let mut changed = false;
        let mut rate_limited_until = None;
        let now = self.clock.now_ms().max(1);
        for (link, status_res) in targets.iter().zip(statuses) {
            let Ok(status) = status_res else {
                continue;
            };
            if status.availability == ChatPullRequestAvailability::RateLimited {
                rate_limited_until = status.retry_at;
                continue;
            }
            if status.availability != ChatPullRequestAvailability::Ready {
                continue;
            }
            let Some(pr) = status.pull_request else {
                continue;
            };
            let snapshot = snapshot_from_summary(&pr, now);
            drop(self.deps.store.update_snapshot(chat_id, &link.pr_ref(), &snapshot));
            if snapshot_changed(link.snapshot.as_ref(), &snapshot) {
                changed = true;
            }
        }
        if changed {
            self.notify(chat_id);
        }
        let mut list = self.list(chat_id)?;
        list.rate_limited_until = rate_limited_until;
        Ok(list)
    }

    pub fn candidates(
        &self,
        chat_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<ChatPullRequestCandidatesResult, String> {
        let ctx = self.chat_context(chat_id, workspace_id);
        let Some(folder) = ctx.folder_path else {
            return Ok(ChatPullRequestCandidatesResult {
                availability: ChatPullRequestAvailability::NotRepo,
                message: Some("This chat is not attached to a workspace folder.".into()),
                retry_at: None,
                pull_requests: vec![],
            });
        };
        let links = self.deps.store.list(chat_id).map_err(|e| e.to_string())?;
        let linked_keys: HashSet<String> = links.iter().map(|l| pull_request_ref_key(&l.pr_ref())).collect();
        let mut views = Vec::new();
        let mut seen = HashSet::new();
        let now = self.clock.now_ms().max(1);

        let mut push = |summary: &GitHubPullRequestSummary| {
            let Some(identity) = pull_request_identity_from_summary(summary) else {
                return;
            };
            let key = pull_request_ref_key(&ChatPullRequestRef {
                host: identity.host,
                repository: identity.repository,
                number: identity.number,
            });
            if !seen.insert(key.clone()) {
                return;
            }
            let existing = links.iter().find(|e| pull_request_ref_key(&e.pr_ref()) == key);
            views.push(view_from_summary(
                summary,
                linked_keys.contains(&key),
                existing.map(|l| l.source),
                existing.map(|l| l.linked_at),
                now,
            ));
        };

        let (for_branch, open) = std::thread::scope(|scope| {
            let gh1 = Arc::clone(&self.deps.github);
            let gh2 = Arc::clone(&self.deps.github);
            let f1 = &folder;
            let f2 = &folder;
            let br = ctx.branch.clone();
            let h1 = br.map(|b| {
                scope.spawn(move || {
                    gh1.list_pull_requests(
                        f1,
                        ListPullRequestsOptions {
                            state: Some("open".into()),
                            limit: None,
                            head_branch: Some(b),
                            interactive: true,
                        },
                    )
                })
            });
            let h2 = scope.spawn(move || {
                gh2.list_pull_requests(
                    f2,
                    ListPullRequestsOptions {
                        state: Some("open".into()),
                        limit: Some(30),
                        head_branch: None,
                        interactive: true,
                    },
                )
            });
            let r1 = h1.map(|h| h.join().unwrap_or(Err(GitHubApiError::Aborted)));
            let r2 = h2.join().unwrap_or(Err(GitHubApiError::Aborted));
            (r1, r2)
        });

        if let Some(Ok(fb)) = for_branch {
            if fb.availability != ChatPullRequestAvailability::Ready {
                return Ok(ChatPullRequestCandidatesResult {
                    availability: fb.availability,
                    message: fb.message,
                    retry_at: fb.retry_at,
                    pull_requests: vec![],
                });
            }
            for s in fb.pull_requests.unwrap_or_default() {
                if s.state == ChatPullRequestState::Open {
                    push(&s);
                }
            }
        }
        let Ok(open) = open else {
            return Ok(ChatPullRequestCandidatesResult {
                availability: ChatPullRequestAvailability::Error,
                message: Some("Failed to list pull requests.".into()),
                retry_at: None,
                pull_requests: vec![],
            });
        };
        if open.availability != ChatPullRequestAvailability::Ready {
            if !views.is_empty() {
                return Ok(ChatPullRequestCandidatesResult {
                    availability: ChatPullRequestAvailability::Ready,
                    message: None,
                    retry_at: None,
                    pull_requests: views,
                });
            }
            return Ok(ChatPullRequestCandidatesResult {
                availability: open.availability,
                message: open.message,
                retry_at: open.retry_at,
                pull_requests: vec![],
            });
        }
        for s in open.pull_requests.unwrap_or_default() {
            push(&s);
        }
        Ok(ChatPullRequestCandidatesResult {
            availability: ChatPullRequestAvailability::Ready,
            message: None,
            retry_at: None,
            pull_requests: views,
        })
    }

    pub fn detect_after_push(
        &self,
        chat_id: &str,
        input: DetectAfterPushInput,
    ) -> Result<ChatPullRequestDetectResult, String> {
        let expected_sha = parse_expected_head_sha(input.expected_head_sha.as_ref())?;
        let repository = parse_pull_request_repository(input.repository.as_ref())?;
        let Some(folder) = (self.deps.workspace_folder_path)(&input.workspace_id) else {
            return Ok(ChatPullRequestDetectResult {
                availability: ChatPullRequestAvailability::NotRepo,
                message: Some("This workspace has no accessible folder.".into()),
                retry_at: None,
                matches: vec![],
                refreshed: vec![],
            });
        };
        let found = self
            .deps
            .github
            .find_for_branch_interactive(&folder, &input.head_branch, repository.as_deref(), true)
            .map_err(|e| e.to_string())?;
        if found.availability != ChatPullRequestAvailability::Ready {
            return Ok(ChatPullRequestDetectResult {
                availability: found.availability,
                message: found.message,
                retry_at: found.retry_at,
                matches: vec![],
                refreshed: vec![],
            });
        }
        let Some(prs) = found.pull_requests else {
            return Ok(ChatPullRequestDetectResult {
                availability: found.availability,
                message: found.message,
                retry_at: found.retry_at,
                matches: vec![],
                refreshed: vec![],
            });
        };
        let links = self.deps.store.list(chat_id).map_err(|e| e.to_string())?;
        let mut matches = Vec::new();
        let mut refreshed = Vec::new();
        let mut unverifiable = 0usize;
        let now = self.clock.now_ms().max(1);
        for summary in prs {
            if summary.state != ChatPullRequestState::Open {
                continue;
            }
            if let Some(ref exp) = expected_sha {
                match &summary.head_sha {
                    None => {
                        unverifiable += 1;
                        continue;
                    }
                    Some(sha) if sha != exp => continue,
                    _ => {}
                }
            }
            let Some(identity) = pull_request_identity_from_summary(&summary) else {
                continue;
            };
            let key = pull_request_ref_key(&ChatPullRequestRef {
                host: identity.host,
                repository: identity.repository,
                number: identity.number,
            });
            if let Some(existing) = links.iter().find(|l| pull_request_ref_key(&l.pr_ref()) == key) {
                if let Ok(Some(updated)) =
                    self.deps.store.update_snapshot(chat_id, &existing.pr_ref(), &snapshot_from_summary(&summary, now))
                {
                    refreshed.push(pull_request_view_from_link(&updated));
                }
            } else {
                matches.push(view_from_summary(&summary, false, None, None, now));
            }
        }
        if !refreshed.is_empty() {
            self.notify(chat_id);
        }
        if unverifiable > 0 && matches.is_empty() && refreshed.is_empty() {
            return Ok(ChatPullRequestDetectResult {
                availability: ChatPullRequestAvailability::Error,
                message: Some(
                    "GitHub lists a pull request for this branch, but its head commit could not be read. Refresh or check GitHub before creating another."
                        .into(),
                ),
                retry_at: None,
                matches: vec![],
                refreshed: vec![],
            });
        }
        Ok(ChatPullRequestDetectResult {
            availability: ChatPullRequestAvailability::Ready,
            message: None,
            retry_at: None,
            matches,
            refreshed,
        })
    }

    pub fn create(&self, chat_id: &str, input: CreatePullRequestInput) -> Result<ChatPullRequestCreateOutcome, String> {
        let expected_sha = parse_expected_head_sha(input.expected_head_sha.as_ref())?;
        let repository = parse_pull_request_repository(input.repository.as_ref())?;
        let Some(folder) = (self.deps.workspace_folder_path)(&input.workspace_id) else {
            return Ok(ChatPullRequestCreateOutcome::Failed {
                message: "This workspace has no accessible folder.".into(),
            });
        };
        let repo = self.deps.github.resolve_repository(&folder, repository.as_deref()).map_err(|e| e.to_string())?;
        if repo.availability != ChatPullRequestAvailability::Ready {
            return Ok(ChatPullRequestCreateOutcome::Failed {
                message: repo
                    .message
                    .unwrap_or_else(|| "This workspace's remote repository could not be identified on GitHub.".into()),
            });
        }
        let Some(repo_ref) = repo.repository else {
            return Ok(ChatPullRequestCreateOutcome::Failed {
                message: "This workspace's remote repository could not be identified on GitHub.".into(),
            });
        };
        let intent = ChatPullRequestCreateIntent {
            operation_id: Uuid::new_v4().to_string(),
            host: repo_ref.host,
            repository: repo_ref.name_with_owner,
            head_branch: input.head_branch.clone(),
            base_branch: input.base_branch.clone(),
            expected_head_sha: expected_sha,
            title: input.title.clone(),
            requested_at: self.clock.now_ms().max(1),
        };
        let recorded = match self.deps.store.record_create_intent(chat_id, &intent) {
            Ok(i) => i,
            Err(e) => return Ok(ChatPullRequestCreateOutcome::Failed { message: e.to_string() }),
        };
        let outcome = match self.deps.github.create_pull_request(
            &folder,
            &GitHubPullRequestCreateInput {
                title: input.title,
                body: input.body,
                base_branch: Some(input.base_branch),
                head_branch: Some(input.head_branch),
                draft: input.draft,
                repository: Some(format!("{}/{}", recorded.host, recorded.repository)),
            },
        ) {
            Ok(GitHubPullRequestCreateResult::Created { pull_request }) => {
                if !matches_create_intent(&recorded, &pull_request) {
                    ChatPullRequestCreateOutcome::Pending {
                        message:
                            "The created pull request no longer matches the recorded intent. Refresh to reconcile it."
                                .into(),
                    }
                } else {
                    match self.link_summary(
                        chat_id,
                        &pull_request,
                        ChatPullRequestSource::Created,
                        Some(&recorded.operation_id),
                    ) {
                        Ok(ChatPullRequestLinkResult::Ok { pull_request }) => {
                            ChatPullRequestCreateOutcome::Created { pull_request }
                        }
                        Ok(ChatPullRequestLinkResult::Err { message }) => {
                            ChatPullRequestCreateOutcome::Failed { message }
                        }
                        Err(e) => {
                            self.notify(chat_id);
                            return Err(e);
                        }
                    }
                }
            }
            Ok(GitHubPullRequestCreateResult::Failed { message, .. }) => {
                drop(self.deps.store.clear_create_intent(chat_id, &recorded.operation_id));
                ChatPullRequestCreateOutcome::Failed { message }
            }
            Ok(GitHubPullRequestCreateResult::Unknown { message }) => {
                match self.reconcile_intent(chat_id, &folder, &recorded, &message) {
                    Ok(o) => o,
                    Err(e) => {
                        self.notify(chat_id);
                        return Err(e);
                    }
                }
            }
            Err(e) => {
                self.notify(chat_id);
                return Err(e.to_string());
            }
        };
        self.notify(chat_id);
        Ok(outcome)
    }

    fn reconcile_intent(
        &self,
        chat_id: &str,
        cwd: &Path,
        intent: &ChatPullRequestCreateIntent,
        cause: &str,
    ) -> Result<ChatPullRequestCreateOutcome, String> {
        match reconcile_pull_request_create(&*self.deps.github, cwd, intent) {
            PullRequestCreateReconciliation::Adopted(pr) => {
                match self.link_summary(chat_id, &pr, ChatPullRequestSource::Created, Some(&intent.operation_id))? {
                    ChatPullRequestLinkResult::Ok { pull_request } => {
                        Ok(ChatPullRequestCreateOutcome::Created { pull_request })
                    }
                    ChatPullRequestLinkResult::Err { message } => Ok(ChatPullRequestCreateOutcome::Failed { message }),
                }
            }
            PullRequestCreateReconciliation::None => Ok(ChatPullRequestCreateOutcome::Pending {
                message: if cause.is_empty() {
                    "GitHub has not exposed a matching pull request yet. The creation remains pending; refresh or check GitHub before retrying."
                        .into()
                } else {
                    cause.to_owned()
                },
            }),
            PullRequestCreateReconciliation::Multiple(candidates) => {
                Ok(ChatPullRequestCreateOutcome::Ambiguous { candidates })
            }
            PullRequestCreateReconciliation::Unavailable { message } => {
                Ok(ChatPullRequestCreateOutcome::Pending { message })
            }
        }
    }

    pub fn dismiss_pending(&self, chat_id: &str, operation_id: &str) -> Result<(), String> {
        self.deps.store.clear_create_intent(chat_id, operation_id).map_err(|e| e.to_string())?;
        self.notify(chat_id);
        Ok(())
    }

    pub fn pending_creates(&self, chat_id: &str) -> Result<Vec<ChatPullRequestPendingCreate>, String> {
        let intents = self.deps.store.list_create_intents(chat_id).map_err(|e| e.to_string())?;
        Ok(intents.into_iter().map(|intent| ChatPullRequestPendingCreate { intent, candidates: None }).collect())
    }

    pub fn adopt_candidate(
        &self,
        chat_id: &str,
        operation_id: &str,
        pr_ref: &ChatPullRequestRef,
    ) -> Result<ChatPullRequestLinkResult, String> {
        let intents = self.deps.store.list_create_intents(chat_id).map_err(|e| e.to_string())?;
        let Some(intent) = intents.into_iter().find(|e| e.operation_id == operation_id) else {
            return Ok(ChatPullRequestLinkResult::Err {
                message: "The pull request creation is no longer pending.".into(),
            });
        };
        if !intent_matches_ref(&intent, pr_ref) {
            return Ok(ChatPullRequestLinkResult::Err {
                message: "That pull request is not in the pending create's repository.".into(),
            });
        }
        let cwd = self.cwd_for(chat_id);
        let status = match self.deps.github.get_pull_request(
            &cwd,
            &repo_selector(&pr_ref.host, &pr_ref.repository),
            pr_ref.number,
            true,
        ) {
            Ok(s) => s,
            Err(e) => return Ok(ChatPullRequestLinkResult::Err { message: e.to_string() }),
        };
        if status.availability != ChatPullRequestAvailability::Ready {
            return Ok(ChatPullRequestLinkResult::Err {
                message: status.message.unwrap_or_else(|| "The pull request could not be read from GitHub.".into()),
            });
        }
        let Some(pr) = status.pull_request else {
            return Ok(ChatPullRequestLinkResult::Err {
                message: status.message.unwrap_or_else(|| "The pull request could not be read from GitHub.".into()),
            });
        };
        if !matches_create_intent(&intent, &pr) {
            return Ok(ChatPullRequestLinkResult::Err {
                message: "That pull request does not match the pending create.".into(),
            });
        }
        self.link_summary(chat_id, &pr, ChatPullRequestSource::Created, Some(operation_id))
    }

    pub fn reconcile_pending(&self, chat_id: &str) -> Result<Vec<ChatPullRequestPendingCreate>, String> {
        let intents = self.deps.store.list_create_intents(chat_id).map_err(|e| e.to_string())?;
        if intents.is_empty() {
            return Ok(vec![]);
        }
        let cwd = self.cwd_for(chat_id);
        let mut resolved = HashMap::new();
        for intent in &intents {
            let outcome = self.reconcile_intent(chat_id, &cwd, intent, "")?;
            resolved.insert(intent.operation_id.clone(), outcome);
        }
        let remaining = self.deps.store.list_create_intents(chat_id).map_err(|e| e.to_string())?;
        Ok(remaining
            .into_iter()
            .map(|intent| {
                let candidates = match resolved.get(&intent.operation_id) {
                    Some(ChatPullRequestCreateOutcome::Ambiguous { candidates }) => Some(candidates.clone()),
                    _ => None,
                };
                ChatPullRequestPendingCreate { intent, candidates }
            })
            .collect())
    }

    pub fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        if !is_safe_chat_pull_request_chat_id(chat_id) {
            return Ok(());
        }
        self.deps.store.delete_chat(chat_id).map_err(|e| e.to_string())
    }
}
