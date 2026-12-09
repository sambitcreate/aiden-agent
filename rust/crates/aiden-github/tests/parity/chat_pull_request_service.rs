//! port-of: main/services/chat-pull-request-service.test.ts

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;

use aiden_github::api::{GitHubApi, GitHubApiError, GitHubApiOptions, HttpResponse};
use aiden_github::chat_pr_service::{
    ChatPullRequestCreateOutcome, ChatPullRequestLinkResult, ChatPullRequestService, ChatPullRequestServiceDeps,
    CreatePullRequestInput, DetectAfterPushInput, GitHubAccessForPullRequests, GitInfoLike,
};
use aiden_github::chat_pull_requests::{
    ChatPullRequestAvailability, ChatPullRequestChecksState, ChatPullRequestCreateIntent, ChatPullRequestCurrentReason,
    ChatPullRequestRef, ChatPullRequestSource, ChatPullRequestState,
};
use aiden_github::fake_server::{FakeCheck, FakeGitHub, FakePullRequest};
use aiden_github::local_repository::{LocalGitHubRepository, LocalRepositoryResult, RepositoryResolver};
use aiden_github::pr_parse::{GitHubPullRequestSummary, GitHubRepositoryRef};
use aiden_github::pr_reader::{BatchedPullRequestReader, BatchedPullRequestReaderOptions};
use aiden_github::pr_service::{
    GitHubPullRequestCreateInput, GitHubPullRequestCreateResult, GitHubPullRequestService,
    GitHubPullRequestServiceOptions, GitHubPullRequestStatus, GitHubRepositoryStatus, ListPullRequestsOptions,
};
use aiden_github::reconciliation::{GitHubPullRequestListStatus, ReconciliationGitHub};
use aiden_github::request_gate::GitHubRateLimitGate;
use aiden_github::store::ChatPullRequestStore;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::{ManualClock, RecordingTransport, fixed_creds};

const CHAT: &str = "chat-test-1";
const REPO: &str = "owner/repo";

fn summary(number: u64) -> GitHubPullRequestSummary {
    GitHubPullRequestSummary {
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/{REPO}/pull/{number}"),
        state: ChatPullRequestState::Open,
        is_draft: None,
        head_branch: "feature/x".into(),
        base_branch: "main".into(),
        head_sha: None,
        author: None,
        review_decision: None,
        mergeable: None,
        updated_at: None,
        checks: vec![],
        checks_state: Some(ChatPullRequestChecksState::Passing),
    }
}

fn ready_pr(pr: GitHubPullRequestSummary) -> GitHubPullRequestStatus {
    GitHubPullRequestStatus {
        availability: ChatPullRequestAvailability::Ready,
        message: None,
        retry_at: None,
        pull_request: Some(pr),
    }
}

fn ready_list(prs: Vec<GitHubPullRequestSummary>) -> GitHubPullRequestListStatus {
    GitHubPullRequestListStatus {
        availability: ChatPullRequestAvailability::Ready,
        message: None,
        retry_at: None,
        pull_requests: Some(prs),
    }
}

#[derive(Default)]
struct CallCounts {
    resolve_repository: AtomicUsize,
    get_pull_request: AtomicUsize,
    get_pull_request_by_url: AtomicUsize,
    find_for_branch: AtomicUsize,
    list_pull_requests: AtomicUsize,
    create_pull_request: AtomicUsize,
    current_pull_request: AtomicUsize,
}

#[allow(clippy::type_complexity)]
struct FakeGitHubAccess {
    calls: Arc<CallCounts>,
    resolve_repository: Option<Arc<dyn Fn(&Path, Option<&str>) -> GitHubRepositoryStatus + Send + Sync>>,
    get_pull_request: Option<Arc<dyn Fn(&Path, &str, u64) -> GitHubPullRequestStatus + Send + Sync>>,
    get_pull_request_by_url: Option<Arc<dyn Fn(&Path, &str) -> GitHubPullRequestStatus + Send + Sync>>,
    find_for_branch: Option<Arc<dyn Fn(&Path, &str, Option<&str>) -> GitHubPullRequestListStatus + Send + Sync>>,
    list_pull_requests:
        Option<Arc<dyn Fn(&Path, &ListPullRequestsOptions) -> GitHubPullRequestListStatus + Send + Sync>>,
    create_pull_request:
        Option<Arc<dyn Fn(&Path, &GitHubPullRequestCreateInput) -> GitHubPullRequestCreateResult + Send + Sync>>,
    current_pull_request: Option<Arc<dyn Fn(&Path) -> GitHubPullRequestStatus + Send + Sync>>,
}

impl Default for FakeGitHubAccess {
    fn default() -> Self {
        Self {
            calls: Arc::new(CallCounts::default()),
            resolve_repository: None,
            get_pull_request: None,
            get_pull_request_by_url: None,
            find_for_branch: None,
            list_pull_requests: None,
            create_pull_request: None,
            current_pull_request: None,
        }
    }
}

impl ReconciliationGitHub for FakeGitHubAccess {
    fn find_for_branch(&self, cwd: &Path, branch: &str, repository: Option<&str>) -> GitHubPullRequestListStatus {
        self.calls.find_for_branch.fetch_add(1, Ordering::SeqCst);
        match &self.find_for_branch {
            Some(f) => f(cwd, branch, repository),
            None => ready_list(vec![]),
        }
    }
}

impl GitHubAccessForPullRequests for FakeGitHubAccess {
    fn resolve_repository(
        &self,
        cwd: &Path,
        repository: Option<&str>,
    ) -> Result<GitHubRepositoryStatus, GitHubApiError> {
        self.calls.resolve_repository.fetch_add(1, Ordering::SeqCst);
        Ok(match &self.resolve_repository {
            Some(f) => f(cwd, repository),
            None => GitHubRepositoryStatus {
                availability: ChatPullRequestAvailability::Ready,
                message: None,
                retry_at: None,
                repository: Some(GitHubRepositoryRef { host: "github.com".into(), name_with_owner: REPO.into() }),
                head_branch: None,
            },
        })
    }
    fn get_pull_request(
        &self,
        cwd: &Path,
        repo: &str,
        number: u64,
        _interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        self.calls.get_pull_request.fetch_add(1, Ordering::SeqCst);
        Ok(match &self.get_pull_request {
            Some(f) => f(cwd, repo, number),
            None => GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::NoPullRequest,
                message: None,
                retry_at: None,
                pull_request: None,
            },
        })
    }
    fn get_pull_request_by_url(
        &self,
        cwd: &Path,
        url: &str,
        _interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        self.calls.get_pull_request_by_url.fetch_add(1, Ordering::SeqCst);
        Ok(match &self.get_pull_request_by_url {
            Some(f) => f(cwd, url),
            None => GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::NoPullRequest,
                message: None,
                retry_at: None,
                pull_request: None,
            },
        })
    }
    fn find_for_branch_interactive(
        &self,
        cwd: &Path,
        branch: &str,
        repository: Option<&str>,
        _interactive: bool,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError> {
        Ok(self.find_for_branch(cwd, branch, repository))
    }
    fn list_pull_requests(
        &self,
        cwd: &Path,
        options: ListPullRequestsOptions,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError> {
        self.calls.list_pull_requests.fetch_add(1, Ordering::SeqCst);
        Ok(match &self.list_pull_requests {
            Some(f) => f(cwd, &options),
            None => ready_list(vec![]),
        })
    }
    fn create_pull_request(
        &self,
        cwd: &Path,
        input: &GitHubPullRequestCreateInput,
    ) -> Result<GitHubPullRequestCreateResult, GitHubApiError> {
        self.calls.create_pull_request.fetch_add(1, Ordering::SeqCst);
        Ok(match &self.create_pull_request {
            Some(f) => f(cwd, input),
            None => GitHubPullRequestCreateResult::Failed {
                availability: ChatPullRequestAvailability::Error,
                message: "not configured".into(),
            },
        })
    }
    fn current_pull_request(&self, cwd: &Path) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        self.calls.current_pull_request.fetch_add(1, Ordering::SeqCst);
        Ok(match &self.current_pull_request {
            Some(f) => f(cwd),
            None => GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::NoPullRequest,
                message: None,
                retry_at: None,
                pull_request: None,
            },
        })
    }
}

fn make_service(
    dir: &Path,
    gh: FakeGitHubAccess,
    branch: Option<&str>,
    on_changed: Option<Arc<dyn Fn(&str) + Send + Sync>>,
) -> (ChatPullRequestService, Arc<CallCounts>) {
    let calls = Arc::clone(&gh.calls);
    let br = branch.unwrap_or("feature/x").to_owned();
    let svc = ChatPullRequestService::new(ChatPullRequestServiceDeps {
        store: ChatPullRequestStore::at(dir),
        github: Arc::new(gh),
        git_info: Arc::new(move |_| {
            Some(GitInfoLike { is_repo: true, branch: Some(br.clone()), has_remote: Some(true) })
        }),
        chat_workspace_id: Arc::new(|_| Some("workspace-1".into())),
        workspace_folder_path: Arc::new(|_| Some(PathBuf::from("/work/repo"))),
        on_changed,
        clock: None,
    });
    (svc, calls)
}

fn pr_num_from_url(url: &str) -> u64 {
    url.rsplit('/').next().and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// ts: link resolves canonical identity through gh and stores it
#[test]
fn link_resolves_canonical_identity_through_gh_and_stores_it() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, _| ready_pr(summary(12)))),
            ..Default::default()
        },
        None,
        None,
    );
    let res = svc.link(CHAT, "https://github.com/Owner/Repo/pull/12").expect("ok");
    assert_eq!(calls.get_pull_request_by_url.load(Ordering::SeqCst), 1);
    match res {
        ChatPullRequestLinkResult::Ok { pull_request } => {
            assert_eq!(pull_request.repository, REPO);
            assert_eq!(pull_request.state, Some(ChatPullRequestState::Open));
            assert_eq!(pull_request.checks_state, Some(Some(ChatPullRequestChecksState::Passing)));
        }
        other => panic!("expected Ok, got {other:?}"),
    }
    let links = svc.list(CHAT).expect("list").links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].source, Some(ChatPullRequestSource::Manual));
}

/// ts: link rejects a non-pull-request URL without calling GitHub
#[test]
fn link_rejects_a_non_pull_request_url_without_calling_github() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(dir.path(), FakeGitHubAccess::default(), None, None);
    assert!(matches!(
        svc.link(CHAT, "https://example.com/not-a-pr").expect("ok"),
        ChatPullRequestLinkResult::Err { .. }
    ));
    assert_eq!(calls.get_pull_request_by_url.load(Ordering::SeqCst), 0);
}

/// ts: linking the same PR twice deduplicates; unlink removes it
#[test]
fn linking_the_same_pr_twice_deduplicates_unlink_removes_it() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, _| ready_pr(summary(12)))),
            ..Default::default()
        },
        None,
        None,
    );
    let url = "https://github.com/owner/repo/pull/12";
    assert!(matches!(svc.link(CHAT, url).expect("ok"), ChatPullRequestLinkResult::Ok { .. }));
    assert!(matches!(svc.link(CHAT, url).expect("ok"), ChatPullRequestLinkResult::Ok { .. }));
    assert_eq!(svc.list(CHAT).expect("list").links.len(), 1);

    let r = ChatPullRequestRef { host: "github.com".into(), repository: REPO.into(), number: 12 };
    assert!(svc.unlink(CHAT, &r).expect("ok"));
    assert!(!svc.unlink(CHAT, &r).expect("ok"));
}

/// ts: detectAfterPush offers unlinked open PRs and refreshes linked ones
#[test]
fn detect_after_push_offers_unlinked_open_prs_and_refreshes_linked_ones() {
    let dir = TempDir::new().expect("tempdir");
    let mut old = summary(41);
    old.title = "Old title".into();
    let found = Arc::new(Mutex::new(vec![old]));
    let found_cb = Arc::clone(&found);
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, _| ready_pr(summary(41)))),
            find_for_branch: Some(Arc::new(move |_, _, _| ready_list(found_cb.lock().expect("lock").clone()))),
            ..Default::default()
        },
        None,
        None,
    );
    svc.link(CHAT, "https://github.com/owner/repo/pull/41").expect("link");

    let mut fresh = summary(41);
    fresh.title = "New title".into();
    *found.lock().expect("lock") = vec![fresh];
    let det = svc
        .detect_after_push(
            CHAT,
            DetectAfterPushInput {
                workspace_id: "workspace-1".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
            },
        )
        .expect("ok");
    assert_eq!(det.availability, ChatPullRequestAvailability::Ready);
    assert!(det.matches.is_empty());
    assert_eq!(det.refreshed.len(), 1);
    assert_eq!(svc.list(CHAT).expect("list").links[0].title.as_deref(), Some("New title"));

    *found.lock().expect("lock") = vec![summary(41), summary(42)];
    let second = svc
        .detect_after_push(
            CHAT,
            DetectAfterPushInput {
                workspace_id: "workspace-1".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
            },
        )
        .expect("ok");
    assert_eq!(second.matches.len(), 1);
    assert_eq!(second.matches[0].number, 42);
    assert_eq!(second.refreshed.len(), 1);
}

/// ts: detectAfterPush on a branch with no PR returns an empty match list
#[test]
fn detect_after_push_on_a_branch_with_no_pr_returns_an_empty_match_list() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(dir.path(), FakeGitHubAccess::default(), None, None);
    let det = svc
        .detect_after_push(
            CHAT,
            DetectAfterPushInput {
                workspace_id: "workspace-1".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
            },
        )
        .expect("ok");
    assert_eq!(det.availability, ChatPullRequestAvailability::Ready);
    assert!(det.matches.is_empty());
}

/// ts: a successful create links the new PR and records no pending intent
#[test]
fn a_successful_create_links_the_new_pr_and_records_no_pending_intent() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| {
                let mut pr = summary(50);
                pr.is_draft = Some(true);
                GitHubPullRequestCreateResult::Created { pull_request: pr }
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let res = svc
        .create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "New work".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
                draft: true,
            },
        )
        .expect("ok");
    assert!(matches!(res, ChatPullRequestCreateOutcome::Created { .. }));
    let links = svc.list(CHAT).expect("list").links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].source, Some(ChatPullRequestSource::Created));
    assert_eq!(links[0].is_draft, Some(true));
    assert!(svc.pending_creates(CHAT).expect("pending").is_empty());
}

/// ts: an unknown create outcome with one match adopts it — never a blind retry
#[test]
fn an_unknown_create_outcome_with_one_match_adopts_it_never_a_blind_retry() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                message: "timed out".into(),
            })),
            find_for_branch: Some(Arc::new(|_, _, _| ready_list(vec![summary(77)]))),
            ..Default::default()
        },
        None,
        None,
    );
    let res = svc
        .create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "New work".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
                draft: false,
            },
        )
        .expect("ok");
    assert!(matches!(res, ChatPullRequestCreateOutcome::Created { .. }));
    assert_eq!(calls.create_pull_request.load(Ordering::SeqCst), 1);
    let links = svc.list(CHAT).expect("list").links;
    assert_eq!(links[0].number, 77);
    assert_eq!(links[0].source, Some(ChatPullRequestSource::Created));
}

/// ts: an unknown outcome with zero matches stays pending instead of allowing a duplicate retry
#[test]
fn an_unknown_outcome_with_zero_matches_stays_pending_instead_of_allowing_a_duplicate_retry() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                message: "timed out".into(),
            })),
            find_for_branch: Some(Arc::new(|_, _, _| ready_list(vec![]))),
            ..Default::default()
        },
        None,
        None,
    );
    let res = svc
        .create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "New work".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
                draft: false,
            },
        )
        .expect("ok");
    assert!(matches!(res, ChatPullRequestCreateOutcome::Pending { .. }));
    assert_eq!(svc.pending_creates(CHAT).expect("pending").len(), 1);
}

/// ts: an unknown outcome with several matches is ambiguous and keeps the intent
#[test]
fn an_unknown_outcome_with_several_matches_is_ambiguous_and_keeps_the_intent() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                message: "timed out".into(),
            })),
            find_for_branch: Some(Arc::new(|_, _, _| ready_list(vec![summary(1), summary(2)]))),
            get_pull_request: Some(Arc::new(|_, _, _| ready_pr(summary(2)))),
            ..Default::default()
        },
        None,
        None,
    );
    let res = svc
        .create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "New work".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
                draft: false,
            },
        )
        .expect("ok");
    match res {
        ChatPullRequestCreateOutcome::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
        other => panic!("expected Ambiguous, got {other:?}"),
    }
    let pending = svc.reconcile_pending(CHAT).expect("reconcile");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].candidates.as_ref().map(Vec::len), Some(2));

    let adopted = svc
        .adopt_candidate(
            CHAT,
            &pending[0].intent.operation_id,
            &ChatPullRequestRef { host: "github.com".into(), repository: REPO.into(), number: 2 },
        )
        .expect("ok");
    assert!(matches!(adopted, ChatPullRequestLinkResult::Ok { .. }));
    assert!(svc.pending_creates(CHAT).expect("pending").is_empty());
    assert_eq!(svc.list(CHAT).expect("list").links[0].number, 2);
}

/// ts: adopting a candidate outside the intent is rejected and keeps it pending
#[test]
fn adopting_a_candidate_outside_the_intent_is_rejected_and_keeps_it_pending() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                message: "timed out".into(),
            })),
            find_for_branch: Some(Arc::new(|_, _, _| ready_list(vec![summary(1), summary(2)]))),
            get_pull_request: Some(Arc::new(|_, _, _| {
                let mut p = summary(2);
                p.head_branch = "other".into();
                ready_pr(p)
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let _ = svc.create(
        CHAT,
        CreatePullRequestInput {
            workspace_id: "workspace-1".into(),
            title: "New work".into(),
            body: None,
            base_branch: "main".into(),
            head_branch: "feature/x".into(),
            expected_head_sha: None,
            repository: None,
            draft: false,
        },
    );
    let op_id = svc.pending_creates(CHAT).expect("pending")[0].intent.operation_id.clone();

    let foreign = svc
        .adopt_candidate(
            CHAT,
            &op_id,
            &ChatPullRequestRef { host: "github.com".into(), repository: "other/repo".into(), number: 2 },
        )
        .expect("ok");
    assert!(matches!(foreign, ChatPullRequestLinkResult::Err { .. }));
    assert_eq!(calls.get_pull_request.load(Ordering::SeqCst), 0);

    let mismatched = svc
        .adopt_candidate(
            CHAT,
            &op_id,
            &ChatPullRequestRef { host: "github.com".into(), repository: REPO.into(), number: 2 },
        )
        .expect("ok");
    assert!(matches!(mismatched, ChatPullRequestLinkResult::Err { .. }));
    assert_eq!(svc.pending_creates(CHAT).expect("pending").len(), 1);
}

/// ts: detectAfterPush only offers PRs whose head matches the pushed commit
#[test]
fn detect_after_push_only_offers_prs_whose_head_matches_the_pushed_commit() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            find_for_branch: Some(Arc::new(|_, _, _| {
                let mut p41 = summary(41);
                p41.head_sha = Some("b".repeat(40));
                let mut p42 = summary(42);
                p42.head_sha = Some("a".repeat(40));
                ready_list(vec![p41, p42])
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let det = svc
        .detect_after_push(
            CHAT,
            DetectAfterPushInput {
                workspace_id: "workspace-1".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: Some(json!("a".repeat(40))),
                repository: None,
            },
        )
        .expect("ok");
    assert_eq!(det.matches.iter().map(|v| v.number).collect::<Vec<_>>(), vec![42]);
}

/// ts: a create lost across restart reconciles on the next pending pass
#[test]
fn a_create_lost_across_restart_reconciles_on_the_next_pending_pass() {
    let dir = TempDir::new().expect("tempdir");
    let first = ChatPullRequestStore::at(dir.path());
    first
        .record_create_intent(
            CHAT,
            &ChatPullRequestCreateIntent {
                operation_id: "op-crash".into(),
                host: "github.com".into(),
                repository: REPO.into(),
                head_branch: "feature/x".into(),
                base_branch: "main".into(),
                expected_head_sha: Some("a".repeat(40)),
                title: "New work".into(),
                requested_at: 1_700,
            },
        )
        .expect("record");

    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            find_for_branch: Some(Arc::new(|_, _, _| {
                let mut p88 = summary(88);
                p88.head_sha = Some("a".repeat(40));
                ready_list(vec![p88])
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let pending = svc.reconcile_pending(CHAT).expect("reconcile");
    assert_eq!(calls.create_pull_request.load(Ordering::SeqCst), 0);
    assert!(pending.is_empty());
    let links = svc.list(CHAT).expect("list").links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].number, 88);
    assert_eq!(links[0].source, Some(ChatPullRequestSource::Created));
}

/// ts: unavailable reconciliation keeps the intent pending
#[test]
fn unavailable_reconciliation_keeps_the_intent_pending() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                message: "killed".into(),
            })),
            find_for_branch: Some(Arc::new(|_, _, _| GitHubPullRequestListStatus {
                availability: ChatPullRequestAvailability::Unauthenticated,
                message: Some("gh auth login required".into()),
                retry_at: None,
                pull_requests: None,
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let res = svc
        .create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "New work".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
                draft: false,
            },
        )
        .expect("ok");
    assert!(matches!(res, ChatPullRequestCreateOutcome::Pending { .. }));
    assert_eq!(svc.pending_creates(CHAT).expect("pending").len(), 1);
}

/// ts: current resolves through the precedence model with workspace context
#[test]
fn current_resolves_through_the_precedence_model_with_workspace_context() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, _| {
                let mut p = summary(12);
                p.head_branch = "other".into();
                ready_pr(p)
            })),
            current_pull_request: Some(Arc::new(|_| ready_pr(summary(9)))),
            ..Default::default()
        },
        None,
        None,
    );
    let disc = svc.current(CHAT).expect("current");
    assert_eq!(disc.reason, ChatPullRequestCurrentReason::Discovered);
    assert_eq!(disc.pull_request.map(|p| p.linked), Some(false));

    svc.link(CHAT, "https://github.com/owner/repo/pull/12").expect("link");
    let cur = svc.current(CHAT).expect("current");
    assert_eq!(cur.reason, ChatPullRequestCurrentReason::RecentOpen);
    assert_eq!(cur.pull_request.map(|p| p.linked), Some(true));
}

/// ts: a branch that pushes under another name resolves to the pull request on that name
#[test]
fn a_branch_that_pushes_under_another_name_resolves_to_the_pull_request_on_that_name() {
    let dir = TempDir::new().expect("tempdir");
    let listed = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let listed_cb = Arc::clone(&listed);
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            resolve_repository: Some(Arc::new(|_, _| GitHubRepositoryStatus {
                availability: ChatPullRequestAvailability::Ready,
                message: None,
                retry_at: None,
                repository: Some(GitHubRepositoryRef { host: "github.com".into(), name_with_owner: REPO.into() }),
                head_branch: Some("user-feature".into()),
            })),
            get_pull_request_by_url: Some(Arc::new(|_, url| {
                let num = pr_num_from_url(url);
                let mut p = summary(num);
                p.head_branch = if num == 12 { "user-feature" } else { "other" }.into();
                ready_pr(p)
            })),
            list_pull_requests: Some(Arc::new(move |_, opts| {
                listed_cb.lock().expect("lock").push(opts.head_branch.clone());
                ready_list(vec![])
            })),
            ..Default::default()
        },
        Some("feature"),
        None,
    );
    svc.link(CHAT, "https://github.com/owner/repo/pull/12").expect("link 12");
    svc.link(CHAT, "https://github.com/owner/repo/pull/13").expect("link 13");
    let cur = svc.current(CHAT).expect("current");
    assert_eq!(cur.reason, ChatPullRequestCurrentReason::WorkspaceBranch);
    assert_eq!(cur.pull_request.map(|p| p.number), Some(12));

    let _ = svc.candidates(CHAT, None).expect("candidates");
    let branches = listed.lock().expect("lock");
    assert!(branches.contains(&Some("user-feature".into())));
    assert!(!branches.contains(&Some("feature".into())));
}

/// ts: the push branch still resolves the pull request when the git status read fails
#[test]
fn the_push_branch_still_resolves_the_pull_request_when_the_git_status_read_fails() {
    let dir = TempDir::new().expect("tempdir");
    let svc = ChatPullRequestService::new(ChatPullRequestServiceDeps {
        store: ChatPullRequestStore::at(dir.path()),
        github: Arc::new(FakeGitHubAccess {
            resolve_repository: Some(Arc::new(|_, _| GitHubRepositoryStatus {
                availability: ChatPullRequestAvailability::Ready,
                message: None,
                retry_at: None,
                repository: Some(GitHubRepositoryRef { host: "github.com".into(), name_with_owner: REPO.into() }),
                head_branch: Some("user-feature".into()),
            })),
            get_pull_request_by_url: Some(Arc::new(|_, url| {
                let num = pr_num_from_url(url);
                let mut p = summary(num);
                p.head_branch = if num == 12 { "user-feature" } else { "other" }.into();
                ready_pr(p)
            })),
            ..Default::default()
        }),
        git_info: Arc::new(|_| None),
        chat_workspace_id: Arc::new(|_| Some("workspace-1".into())),
        workspace_folder_path: Arc::new(|_| Some(PathBuf::from("/work/repo"))),
        on_changed: None,
        clock: None,
    });
    svc.link(CHAT, "https://github.com/owner/repo/pull/12").expect("link 12");
    svc.link(CHAT, "https://github.com/owner/repo/pull/13").expect("link 13");
    let cur = svc.current(CHAT).expect("current");
    assert_eq!(cur.reason, ChatPullRequestCurrentReason::WorkspaceBranch);
    assert_eq!(cur.pull_request.map(|p| p.number), Some(12));
}

/// ts: sidebar reads each chat's best cached PR without calling GitHub
#[test]
fn sidebar_reads_each_chat_best_cached_pr_without_calling_github() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, url| {
                let num = pr_num_from_url(url);
                let mut p = summary(num);
                if num == 11 || num == 20 {
                    p.state = ChatPullRequestState::Merged;
                }
                ready_pr(p)
            })),
            ..Default::default()
        },
        None,
        None,
    );
    svc.link("chat-a", "https://github.com/owner/repo/pull/12").expect("link");
    svc.link("chat-a", "https://github.com/owner/repo/pull/11").expect("link");
    svc.link("chat-b", "https://github.com/owner/repo/pull/20").expect("link");
    svc.link("chat-c", "https://github.com/owner/repo/pull/30").expect("link");
    svc.unlink("chat-c", &ChatPullRequestRef { host: "github.com".into(), repository: REPO.into(), number: 30 })
        .expect("unlink");
    let before = calls.get_pull_request_by_url.load(Ordering::SeqCst);

    let rows = svc.sidebar(&["chat-a".into(), "chat-b".into(), "chat-c".into(), "chat-unlinked".into()]);
    assert_eq!(calls.get_pull_request_by_url.load(Ordering::SeqCst), before);
    let mut keys: Vec<&String> = rows.keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["chat-a", "chat-b", "chat-c"]);
    assert_eq!(rows["chat-a"].pull_request.as_ref().map(|p| p.number), Some(12));
    assert_eq!(rows["chat-a"].pull_request.as_ref().and_then(|p| p.state), Some(ChatPullRequestState::Open));
    assert_eq!(rows["chat-b"].pull_request.as_ref().map(|p| p.number), Some(20));
    assert_eq!(rows["chat-b"].pull_request.as_ref().and_then(|p| p.state), Some(ChatPullRequestState::Merged));
    assert!(rows["chat-c"].pull_request.is_none());
    assert_eq!(rows["chat-c"].dismissed, vec!["github.com/owner/repo#30"]);
}

/// ts: deleteChat removes the link file and never calls GitHub
#[test]
fn delete_chat_removes_the_link_file_and_never_calls_github() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, _| ready_pr(summary(12)))),
            ..Default::default()
        },
        None,
        None,
    );
    svc.link(CHAT, "https://github.com/owner/repo/pull/12").expect("link");
    let before = calls.get_pull_request_by_url.load(Ordering::SeqCst);
    svc.delete_chat(CHAT).expect("delete");
    assert_eq!(fs::read_dir(dir.path()).expect("readdir").count(), 0);
    assert_eq!(calls.get_pull_request_by_url.load(Ordering::SeqCst), before);
}

/// ts: detectAfterPush treats an unreadable head SHA as unverifiable, not absent
#[test]
fn detect_after_push_treats_an_unreadable_head_sha_as_unverifiable_not_absent() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            find_for_branch: Some(Arc::new(|_, _, _| ready_list(vec![summary(41)]))),
            ..Default::default()
        },
        None,
        None,
    );
    let det = svc
        .detect_after_push(
            CHAT,
            DetectAfterPushInput {
                workspace_id: "workspace-1".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: Some(json!("a".repeat(40))),
                repository: None,
            },
        )
        .expect("ok");
    assert_eq!(det.availability, ChatPullRequestAvailability::Error);
    assert!(det.matches.is_empty());
    assert!(det.message.unwrap_or_default().contains("head commit could not be read"));
}

/// ts: an unknown create reconciles against the normalized intent SHA
#[test]
fn an_unknown_create_reconciles_against_the_normalized_intent_sha() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                message: "killed".into(),
            })),
            find_for_branch: Some(Arc::new(|_, _, _| {
                let mut p88 = summary(88);
                p88.head_sha = Some("a".repeat(40));
                ready_list(vec![p88])
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let res = svc
        .create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "New work".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: Some(json!("A".repeat(40))),
                repository: None,
                draft: false,
            },
        )
        .expect("ok");
    match res {
        ChatPullRequestCreateOutcome::Created { pull_request } => assert_eq!(pull_request.number, 88),
        other => panic!("expected Created, got {other:?}"),
    }
    assert!(svc.pending_creates(CHAT).expect("pending").is_empty());
}

/// ts: invalid supplied SHA cannot start detection or creation
#[test]
fn invalid_supplied_sha_cannot_start_detection_or_creation() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(dir.path(), FakeGitHubAccess::default(), None, None);
    for sha in ["invalid", "", &"a".repeat(65), " aaaa"] {
        let e1 = svc
            .detect_after_push(
                CHAT,
                DetectAfterPushInput {
                    workspace_id: "workspace-1".into(),
                    head_branch: "feature/x".into(),
                    expected_head_sha: Some(json!(sha)),
                    repository: None,
                },
            )
            .expect_err("reject");
        assert!(e1.contains("expectedHeadSha"));
        let e2 = svc
            .create(
                CHAT,
                CreatePullRequestInput {
                    workspace_id: "workspace-1".into(),
                    title: "Title".into(),
                    body: None,
                    base_branch: "main".into(),
                    head_branch: "feature/x".into(),
                    expected_head_sha: Some(json!(sha)),
                    repository: None,
                    draft: false,
                },
            )
            .expect_err("reject");
        assert!(e2.contains("expectedHeadSha"));
    }
    assert_eq!(calls.find_for_branch.load(Ordering::SeqCst), 0);
    assert_eq!(calls.create_pull_request.load(Ordering::SeqCst), 0);
    assert!(svc.pending_creates(CHAT).expect("pending").is_empty());
}

/// ts: failed link publication retains the successful create intent for restart
#[test]
fn failed_link_publication_retains_the_successful_create_intent_for_restart() {
    let dir = TempDir::new().expect("tempdir");
    let fail_on_link = Arc::new(AtomicBool::new(false));
    let fail_cb = Arc::clone(&fail_on_link);
    let store = ChatPullRequestStore::at(dir.path()).with_before_write_publish(Arc::new(move || {
        if fail_cb.load(Ordering::SeqCst) {
            return Err(aiden_fs::StoreError::other("disk full"));
        }
        Ok(())
    }));
    let fail_in_create = Arc::clone(&fail_on_link);
    let svc = ChatPullRequestService::new(ChatPullRequestServiceDeps {
        store,
        github: Arc::new(FakeGitHubAccess {
            create_pull_request: Some(Arc::new(move |_, _| {
                fail_in_create.store(true, Ordering::SeqCst);
                GitHubPullRequestCreateResult::Created { pull_request: summary(12) }
            })),
            ..Default::default()
        }),
        git_info: Arc::new(|_| {
            Some(GitInfoLike { is_repo: true, branch: Some("feature/x".into()), has_remote: Some(true) })
        }),
        chat_workspace_id: Arc::new(|_| Some("workspace-1".into())),
        workspace_folder_path: Arc::new(|_| Some(PathBuf::from("/work/repo"))),
        on_changed: None,
        clock: None,
    });
    let err = svc
        .create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "Title".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
                draft: false,
            },
        )
        .expect_err("disk full");
    assert!(err.contains("disk full"), "{err}");
    assert_eq!(ChatPullRequestStore::at(dir.path()).list_create_intents(CHAT).expect("intents").len(), 1);
}

/// ts: unlink survives restart and suppresses automatic current-PR discovery until explicitly relinked
#[test]
fn unlink_survives_restart_and_suppresses_automatic_current_pr_discovery_until_explicitly_relinked() {
    let dir = TempDir::new().expect("tempdir");
    let mk_gh = || FakeGitHubAccess {
        get_pull_request_by_url: Some(Arc::new(|_, _| ready_pr(summary(12)))),
        current_pull_request: Some(Arc::new(|_| ready_pr(summary(12)))),
        ..Default::default()
    };
    let (svc, _) = make_service(dir.path(), mk_gh(), None, None);
    svc.link(CHAT, &summary(12).url).expect("link");
    svc.unlink(CHAT, &ChatPullRequestRef { host: "github.com".into(), repository: REPO.into(), number: 12 })
        .expect("unlink");

    let (restarted, _) = make_service(dir.path(), mk_gh(), None, None);
    assert_eq!(restarted.current(CHAT).expect("cur").reason, ChatPullRequestCurrentReason::None);
    assert!(restarted.list(CHAT).expect("list").links.is_empty());
    restarted.link(CHAT, &summary(12).url).expect("relink");
    assert_eq!(restarted.current(CHAT).expect("cur").pull_request.map(|p| p.number), Some(12));
}

/// ts: only explicit manual resolution clears an unknown create that is absent from lookup
#[test]
fn only_explicit_manual_resolution_clears_an_unknown_create_that_is_absent_from_lookup() {
    let dir = TempDir::new().expect("tempdir");
    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                message: "network error".into(),
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let inp = || CreatePullRequestInput {
        workspace_id: "workspace-1".into(),
        title: "Title".into(),
        body: None,
        base_branch: "main".into(),
        head_branch: "feature/x".into(),
        expected_head_sha: None,
        repository: None,
        draft: false,
    };
    assert!(matches!(svc.create(CHAT, inp()).expect("ok"), ChatPullRequestCreateOutcome::Pending { .. }));
    assert!(matches!(svc.create(CHAT, inp()).expect("ok"), ChatPullRequestCreateOutcome::Failed { .. }));
    assert_eq!(calls.create_pull_request.load(Ordering::SeqCst), 1);

    let op_id = svc.pending_creates(CHAT).expect("pending")[0].intent.operation_id.clone();
    svc.dismiss_pending(CHAT, &op_id).expect("dismiss");
    assert!(svc.pending_creates(CHAT).expect("pending").is_empty());
    assert!(matches!(svc.create(CHAT, inp()).expect("ok"), ChatPullRequestCreateOutcome::Pending { .. }));
    assert_eq!(calls.create_pull_request.load(Ordering::SeqCst), 2);
}

/// ts: chat deletion fences a delayed GitHub link response
#[test]
fn chat_deletion_fences_a_delayed_github_link_response() {
    let dir = TempDir::new().expect("tempdir");
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let entered_cb = Arc::clone(&entered);
    let release_cb = Arc::clone(&release);
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(move |_, _| {
                entered_cb.wait();
                release_cb.wait();
                ready_pr(summary(12))
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let svc = Arc::new(svc);
    let svc_t = Arc::clone(&svc);
    let handle = thread::spawn(move || svc_t.link(CHAT, &summary(12).url));
    entered.wait();
    svc.delete_chat(CHAT).expect("delete");
    release.wait();
    let err = handle.join().expect("join").expect_err("deleted");
    assert!(err.contains("deleted"), "{err}");
    assert!(ChatPullRequestStore::at(dir.path()).list(CHAT).expect("list").is_empty());
    assert_eq!(fs::read_dir(dir.path()).expect("readdir").count(), 0);
}

/// ts: chat deletion fences a delayed successful remote create
#[test]
fn chat_deletion_fences_a_delayed_successful_remote_create() {
    let dir = TempDir::new().expect("tempdir");
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let entered_cb = Arc::clone(&entered);
    let release_cb = Arc::clone(&release);
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            create_pull_request: Some(Arc::new(move |_, _| {
                entered_cb.wait();
                release_cb.wait();
                GitHubPullRequestCreateResult::Created { pull_request: summary(12) }
            })),
            ..Default::default()
        },
        None,
        None,
    );
    let svc = Arc::new(svc);
    let svc_t = Arc::clone(&svc);
    let handle = thread::spawn(move || {
        svc_t.create(
            CHAT,
            CreatePullRequestInput {
                workspace_id: "workspace-1".into(),
                title: "Title".into(),
                body: None,
                base_branch: "main".into(),
                head_branch: "feature/x".into(),
                expected_head_sha: None,
                repository: None,
                draft: false,
            },
        )
    });
    entered.wait();
    svc.delete_chat(CHAT).expect("delete");
    release.wait();
    let err = handle.join().expect("join").expect_err("deleted");
    assert!(err.contains("deleted"), "{err}");
    assert!(ChatPullRequestStore::at(dir.path()).list_create_intents(CHAT).expect("intents").is_empty());
    assert_eq!(fs::read_dir(dir.path()).expect("readdir").count(), 0);
}

/// ts: every unresolved create outcome notifies after its durable intent is visible
#[test]
fn every_unresolved_create_outcome_notifies_after_its_durable_intent_is_visible() {
    let lookups = [
        ready_list(vec![]),
        ready_list(vec![summary(1), summary(2)]),
        GitHubPullRequestListStatus {
            availability: ChatPullRequestAvailability::Error,
            message: None,
            retry_at: None,
            pull_requests: None,
        },
    ];
    for lookup in lookups {
        let dir = TempDir::new().expect("tempdir");
        let visible = Arc::new(Mutex::new(Vec::<usize>::new()));
        let vis_cb = Arc::clone(&visible);
        let dir_path = dir.path().to_path_buf();
        let (svc, _) = make_service(
            dir.path(),
            FakeGitHubAccess {
                create_pull_request: Some(Arc::new(|_, _| GitHubPullRequestCreateResult::Unknown {
                    message: "uncertain".into(),
                })),
                find_for_branch: Some(Arc::new(move |_, _, _| lookup.clone())),
                ..Default::default()
            },
            None,
            Some(Arc::new(move |cid| {
                let count = ChatPullRequestStore::at(&dir_path).list_create_intents(cid).expect("intents").len();
                vis_cb.lock().expect("lock").push(count);
            })),
        );
        let res = svc
            .create(
                CHAT,
                CreatePullRequestInput {
                    workspace_id: "workspace-1".into(),
                    title: "Title".into(),
                    body: None,
                    base_branch: "main".into(),
                    head_branch: "feature/x".into(),
                    expected_head_sha: None,
                    repository: None,
                    draft: false,
                },
            )
            .expect("ok");
        assert!(matches!(
            res,
            ChatPullRequestCreateOutcome::Pending { .. } | ChatPullRequestCreateOutcome::Ambiguous { .. }
        ));
        assert_eq!(*visible.lock().expect("lock"), vec![1]);
    }
}

/// ts: a rate limit keeps cached snapshots and tells the caller when reads resume
#[test]
fn a_rate_limit_keeps_cached_snapshots_and_tells_the_caller_when_reads_resume() {
    let dir = TempDir::new().expect("tempdir");
    let retry_at = 1_800_000_000_000i64;
    let limited = Arc::new(AtomicBool::new(false));
    let limited_cb = Arc::clone(&limited);
    let changes = Arc::new(AtomicUsize::new(0));
    let changes_cb = Arc::clone(&changes);
    let (svc, calls) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, _| ready_pr(summary(12)))),
            get_pull_request: Some(Arc::new(move |_, _, _| {
                if limited_cb.load(Ordering::SeqCst) {
                    GitHubPullRequestStatus {
                        availability: ChatPullRequestAvailability::RateLimited,
                        message: Some("paused".into()),
                        retry_at: Some(retry_at),
                        pull_request: None,
                    }
                } else {
                    ready_pr(summary(12))
                }
            })),
            current_pull_request: Some(Arc::new(move |_| GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::RateLimited,
                message: Some("paused".into()),
                retry_at: Some(retry_at),
                pull_request: None,
            })),
            ..Default::default()
        },
        None,
        Some(Arc::new(move |_| {
            changes_cb.fetch_add(1, Ordering::SeqCst);
        })),
    );
    svc.link(CHAT, "https://github.com/owner/repo/pull/12").expect("link");
    let linked_changes = changes.load(Ordering::SeqCst);
    limited.store(true, Ordering::SeqCst);

    let refreshed = svc.refresh(CHAT, None).expect("refresh");
    assert_eq!(refreshed.rate_limited_until, Some(retry_at));
    assert_eq!(refreshed.links.len(), 1);
    assert_eq!(refreshed.links[0].checks_state, Some(Some(ChatPullRequestChecksState::Passing)));
    assert_eq!(calls.get_pull_request.load(Ordering::SeqCst), 1);
    assert_eq!(changes.load(Ordering::SeqCst), linked_changes);

    let cur = svc.current(CHAT).expect("current");
    assert_eq!(cur.rate_limited_until, Some(retry_at));
    assert_eq!(cur.message.as_deref(), Some("paused"));
}

/// ts: refresh reads every link together and announces only real changes
#[test]
fn refresh_reads_every_link_together_and_announces_only_real_changes() {
    let dir = TempDir::new().expect("tempdir");
    let failing = Arc::new(AtomicBool::new(false));
    let failing_cb = Arc::clone(&failing);
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let inf_cb = Arc::clone(&in_flight);
    let max_cb = Arc::clone(&max_in_flight);
    let changes = Arc::new(AtomicUsize::new(0));
    let changes_cb = Arc::clone(&changes);
    let (svc, _) = make_service(
        dir.path(),
        FakeGitHubAccess {
            get_pull_request_by_url: Some(Arc::new(|_, url| ready_pr(summary(pr_num_from_url(url))))),
            get_pull_request: Some(Arc::new(move |_, _, number| {
                let cur = inf_cb.fetch_add(1, Ordering::SeqCst) + 1;
                max_cb.fetch_max(cur, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(25));
                inf_cb.fetch_sub(1, Ordering::SeqCst);
                let mut p = summary(number);
                if number == 13 && failing_cb.load(Ordering::SeqCst) {
                    p.checks_state = Some(ChatPullRequestChecksState::Failing);
                }
                ready_pr(p)
            })),
            ..Default::default()
        },
        None,
        Some(Arc::new(move |_| {
            changes_cb.fetch_add(1, Ordering::SeqCst);
        })),
    );
    svc.link(CHAT, "https://github.com/owner/repo/pull/12").expect("link 12");
    svc.link(CHAT, "https://github.com/owner/repo/pull/13").expect("link 13");
    let linked = changes.load(Ordering::SeqCst);

    svc.refresh(CHAT, None).expect("refresh");
    assert_eq!(changes.load(Ordering::SeqCst), linked, "an unchanged refresh is silent");
    assert_eq!(max_in_flight.load(Ordering::SeqCst), 2);

    failing.store(true, Ordering::SeqCst);
    let refreshed = svc.refresh(CHAT, None).expect("refresh 2");
    assert_eq!(changes.load(Ordering::SeqCst), linked + 1);
    let p13 = refreshed.links.into_iter().find(|l| l.number == 13).expect("13");
    assert_eq!(p13.checks_state, Some(Some(ChatPullRequestChecksState::Failing)));
}

struct OwnerRepoResolver;
impl RepositoryResolver for OwnerRepoResolver {
    fn resolve(&self, _cwd: &Path) -> LocalRepositoryResult {
        LocalRepositoryResult::Ok(LocalGitHubRepository {
            host: "github.com".into(),
            owner: "owner".into(),
            name: "repo".into(),
            branch: Some("feature/x".into()),
            head_branch: Some("feature/x".into()),
            head_owner: Some("owner".into()),
            head_sha: None,
        })
    }
}

/// ts: explicit refresh bypasses a fresh background cache after remote CI changes
#[test]
fn explicit_refresh_bypasses_a_fresh_background_cache_after_remote_ci_changes() {
    let dir = TempDir::new().expect("tempdir");
    let clock = ManualClock::new(1_791_374_400_000);
    let github = FakeGitHub::new(
        "github.com",
        vec!["owner/repo".into()],
        vec![FakePullRequest {
            repository: "owner/repo".into(),
            number: 12,
            title: "PR 12".into(),
            state: "OPEN".into(),
            is_draft: false,
            head_ref_name: "feature/x".into(),
            base_ref_name: "main".into(),
            head_ref_oid: "a".repeat(40),
            head_owner: "owner".into(),
            checks: vec![FakeCheck {
                name: "ci".into(),
                status: "COMPLETED".into(),
                conclusion: Some("SUCCESS".into()),
            }],
            created_at: 1,
            updated_at: 1,
        }],
        Some(clock.clone()),
    );
    let gh_cb = Arc::clone(&github);
    let transport = RecordingTransport::new(move |_, req| Ok(gh_cb.answer(req)));
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "token-a")]),
        gate: None,
        transport: Some(transport.clone()),
        clock: Some(clock.clone()),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    let reader = BatchedPullRequestReader::new(BatchedPullRequestReaderOptions {
        api,
        clock: Some(clock.clone()),
        window_ms: Some(10),
        max_entries: None,
    });
    let pr_service = Arc::new(GitHubPullRequestService::new(GitHubPullRequestServiceOptions {
        reader: Arc::new(reader),
        repositories: Arc::new(OwnerRepoResolver),
        runner: None,
        resolve_binary: Some(Arc::new(|| "gh".into())),
        create_timeout_ms: None,
        max_buffer_bytes: None,
    }));
    let svc = ChatPullRequestService::new(ChatPullRequestServiceDeps {
        store: ChatPullRequestStore::at(dir.path()),
        github: pr_service.clone(),
        git_info: Arc::new(|_| {
            Some(GitInfoLike { is_repo: true, branch: Some("feature/x".into()), has_remote: Some(true) })
        }),
        chat_workspace_id: Arc::new(|_| Some("workspace-1".into())),
        workspace_folder_path: Arc::new(|_| Some(PathBuf::from("/work/repo"))),
        on_changed: None,
        clock: Some(clock),
    });

    let linked = svc.link(CHAT, "https://github.com/owner/repo/pull/12").expect("link");
    assert!(
        matches!(linked, ChatPullRequestLinkResult::Ok { ref pull_request } if pull_request.checks_state == Some(Some(ChatPullRequestChecksState::Passing)))
    );

    github.update_pull_request("owner/repo", 12, |p| {
        p.checks =
            vec![FakeCheck { name: "ci".into(), status: "COMPLETED".into(), conclusion: Some("FAILURE".into()) }];
    });
    let after_link = transport.requests().len();
    let stale =
        pr_service.get_pull_request(Path::new("/work/repo"), "github.com/owner/repo", 12, None, false).expect("ok");
    assert_eq!(stale.pull_request.and_then(|p| p.checks_state), Some(ChatPullRequestChecksState::Passing));
    assert_eq!(transport.requests().len(), after_link);

    let refreshed = svc.refresh(CHAT, None).expect("refresh");
    assert_eq!(refreshed.links[0].checks_state, Some(Some(ChatPullRequestChecksState::Failing)));
    assert!(transport.requests().len() > after_link);
}

/// ts: the link chooser and post-push detection may spend the reserve kept for user actions
#[test]
fn the_link_chooser_and_post_push_detection_may_spend_the_reserve_kept_for_user_actions() {
    let dir = TempDir::new().expect("tempdir");
    for action in ["chooser", "detect"] {
        let clock = ManualClock::new(1_791_374_400_000);
        let github = FakeGitHub::new(
            "github.com",
            vec!["owner/repo".into()],
            vec![FakePullRequest {
                repository: "owner/repo".into(),
                number: 12,
                title: "PR 12".into(),
                state: "OPEN".into(),
                is_draft: false,
                head_ref_name: "feature/x".into(),
                base_ref_name: "main".into(),
                head_ref_oid: "a".repeat(40),
                head_owner: "owner".into(),
                checks: vec![],
                created_at: 1,
                updated_at: 1,
            }],
            Some(clock.clone()),
        );
        let gh_cb = Arc::clone(&github);
        let transport = RecordingTransport::new(move |_, req| {
            let mut resp = gh_cb.answer(req);
            if let Ok(mut body) = serde_json::from_str::<Value>(&resp.body) {
                if let Some(rl) =
                    body.get_mut("data").and_then(|d| d.get_mut("rateLimit")).and_then(Value::as_object_mut)
                {
                    rl.insert("remaining".into(), json!(400));
                }
                resp.body = body.to_string();
            }
            Ok(HttpResponse { status: resp.status, headers: resp.headers, body: resp.body })
        });
        let api = Arc::new(GitHubApi::new(GitHubApiOptions {
            credentials: fixed_creds(&[("github.com", "token-a")]),
            gate: Some(Arc::new(GitHubRateLimitGate::new(Some(clock.clone()), None))),
            transport: Some(transport),
            clock: Some(clock.clone()),
            concurrency: None,
            background_concurrency: None,
            timeout_ms: None,
            max_response_bytes: None,
            user_agent: None,
        }));
        let reader = BatchedPullRequestReader::new(BatchedPullRequestReaderOptions {
            api,
            clock: Some(clock.clone()),
            window_ms: Some(10),
            max_entries: None,
        });
        let pr_service = Arc::new(GitHubPullRequestService::new(GitHubPullRequestServiceOptions {
            reader: Arc::new(reader),
            repositories: Arc::new(OwnerRepoResolver),
            runner: None,
            resolve_binary: Some(Arc::new(|| "gh".into())),
            create_timeout_ms: None,
            max_buffer_bytes: None,
        }));
        let svc = ChatPullRequestService::new(ChatPullRequestServiceDeps {
            store: ChatPullRequestStore::at(dir.path().join(action)),
            github: pr_service.clone(),
            git_info: Arc::new(|_| {
                Some(GitInfoLike { is_repo: true, branch: Some("feature/x".into()), has_remote: Some(true) })
            }),
            chat_workspace_id: Arc::new(|_| Some("workspace-1".into())),
            workspace_folder_path: Arc::new(|_| Some(PathBuf::from("/work/repo"))),
            on_changed: None,
            clock: Some(clock),
        });

        let observed =
            pr_service.get_pull_request(Path::new("/work/repo"), "github.com/owner/repo", 12, None, false).expect("ok");
        assert_eq!(observed.availability, ChatPullRequestAvailability::Ready);
        let bg = pr_service
            .list_pull_requests(
                Path::new("/work/repo"),
                ListPullRequestsOptions { state: Some("open".into()), limit: Some(30), ..Default::default() },
                None,
            )
            .expect("ok");
        assert_eq!(bg.availability, ChatPullRequestAvailability::RateLimited);

        if action == "chooser" {
            let cands = svc.candidates(CHAT, None).expect("cands");
            assert_eq!(cands.availability, ChatPullRequestAvailability::Ready, "{:?}", cands.message);
            assert_eq!(cands.pull_requests.iter().map(|p| p.number).collect::<Vec<_>>(), vec![12]);
        } else {
            let det = svc
                .detect_after_push(
                    CHAT,
                    DetectAfterPushInput {
                        workspace_id: "workspace-1".into(),
                        head_branch: "feature/x".into(),
                        expected_head_sha: Some(json!("a".repeat(40))),
                        repository: Some(json!("github.com/owner/repo")),
                    },
                )
                .expect("det");
            assert_eq!(det.availability, ChatPullRequestAvailability::Ready, "{:?}", det.message);
            assert_eq!(det.matches.iter().map(|p| p.number).collect::<Vec<_>>(), vec![12]);
        }
    }
}
