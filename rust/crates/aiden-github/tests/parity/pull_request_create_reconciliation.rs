//! port-of: main/services/pull-request-create-reconciliation.test.ts

use std::path::Path;

use aiden_github::chat_pull_requests::{
    ChatPullRequestAvailability, ChatPullRequestCreateIntent, ChatPullRequestRef, ChatPullRequestState,
};
use aiden_github::pr_parse::GitHubPullRequestSummary;
use aiden_github::reconciliation::{
    GitHubPullRequestListStatus, PullRequestCreateReconciliation, ReconciliationGitHub, intent_matches_ref,
    reconcile_pull_request_create,
};

fn intent() -> ChatPullRequestCreateIntent {
    ChatPullRequestCreateIntent {
        operation_id: "op-1".into(),
        host: "github.com".into(),
        repository: "owner/repo".into(),
        head_branch: "feature/x".into(),
        base_branch: "main".into(),
        expected_head_sha: Some("a".repeat(40)),
        title: "Add x".into(),
        requested_at: 1_700,
    }
}

fn summary(number: u64) -> GitHubPullRequestSummary {
    GitHubPullRequestSummary {
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/owner/repo/pull/{number}"),
        state: ChatPullRequestState::Open,
        is_draft: None,
        head_branch: "feature/x".into(),
        base_branch: "main".into(),
        head_sha: Some("a".repeat(40)),
        author: None,
        review_decision: None,
        mergeable: None,
        updated_at: None,
        checks: vec![],
        checks_state: None,
    }
}

struct StubGitHub {
    status: GitHubPullRequestListStatus,
    assert_repo: Option<String>,
    panic_on_query: bool,
}

impl StubGitHub {
    fn ready(prs: Vec<GitHubPullRequestSummary>) -> Self {
        Self {
            status: GitHubPullRequestListStatus {
                availability: ChatPullRequestAvailability::Ready,
                message: None,
                retry_at: None,
                pull_requests: Some(prs),
            },
            assert_repo: None,
            panic_on_query: false,
        }
    }
}

impl ReconciliationGitHub for StubGitHub {
    fn find_for_branch(&self, _cwd: &Path, _branch: &str, repository: Option<&str>) -> GitHubPullRequestListStatus {
        assert!(!self.panic_on_query, "must not query");
        if let Some(expected) = &self.assert_repo {
            assert_eq!(repository, Some(expected.as_str()));
        }
        self.status.clone()
    }
}

/// ts: zero matching PRs reports only that the lookup currently has no candidates
#[test]
fn zero_matching_prs_reports_only_that_the_lookup_currently_has_no_candidates() {
    let outcome = reconcile_pull_request_create(&StubGitHub::ready(vec![]), Path::new("/work"), &intent());
    assert_eq!(outcome, PullRequestCreateReconciliation::None);
}

/// ts: exactly one matching PR is adopted
#[test]
fn exactly_one_matching_pr_is_adopted() {
    let outcome = reconcile_pull_request_create(&StubGitHub::ready(vec![summary(42)]), Path::new("/work"), &intent());
    match outcome {
        PullRequestCreateReconciliation::Adopted(pr) => assert_eq!(pr.number, 42),
        other => panic!("expected Adopted, got {other:?}"),
    }
}

/// ts: multiple matching PRs are returned for the user instead of guessed
#[test]
fn multiple_matching_prs_are_returned_for_the_user_instead_of_guessed() {
    let outcome =
        reconcile_pull_request_create(&StubGitHub::ready(vec![summary(1), summary(2)]), Path::new("/work"), &intent());
    match outcome {
        PullRequestCreateReconciliation::Multiple(cands) => {
            let nums: Vec<u64> = cands.iter().map(|c| c.pr_ref.number).collect();
            assert_eq!(nums, vec![1, 2]);
        }
        other => panic!("expected Multiple, got {other:?}"),
    }
}

/// ts: a matching branch with an advanced head stays unresolved
#[test]
fn a_matching_branch_with_an_advanced_head_stays_unresolved() {
    let mut pr = summary(9);
    pr.head_sha = Some("b".repeat(40));
    let outcome = reconcile_pull_request_create(&StubGitHub::ready(vec![pr]), Path::new("/work"), &intent());
    assert!(matches!(outcome, PullRequestCreateReconciliation::Multiple(_)));
}

/// ts: a matching head branch targeting another base branch is not adopted
#[test]
fn a_matching_head_branch_targeting_another_base_branch_is_not_adopted() {
    let mut pr = summary(9);
    pr.base_branch = "release".into();
    let outcome = reconcile_pull_request_create(&StubGitHub::ready(vec![pr]), Path::new("/work"), &intent());
    assert_eq!(outcome, PullRequestCreateReconciliation::None);
}

/// ts: a candidate whose head SHA cannot be read stays unresolved for the user
#[test]
fn a_candidate_whose_head_sha_cannot_be_read_stays_unresolved_for_the_user() {
    let mut pr = summary(9);
    pr.head_sha = None;
    let outcome = reconcile_pull_request_create(&StubGitHub::ready(vec![pr]), Path::new("/work"), &intent());
    match outcome {
        PullRequestCreateReconciliation::Multiple(cands) => {
            assert_eq!(cands.iter().map(|c| c.pr_ref.number).collect::<Vec<_>>(), vec![9]);
        }
        other => panic!("expected Multiple, got {other:?}"),
    }
}

/// ts: a verified match is not adopted while a sibling's head SHA is unreadable
#[test]
fn a_verified_match_is_not_adopted_while_a_sibling_head_sha_is_unreadable() {
    let mut pr9 = summary(9);
    pr9.head_sha = None;
    let outcome =
        reconcile_pull_request_create(&StubGitHub::ready(vec![summary(1), pr9]), Path::new("/work"), &intent());
    match outcome {
        PullRequestCreateReconciliation::Multiple(cands) => {
            assert_eq!(cands.iter().map(|c| c.pr_ref.number).collect::<Vec<_>>(), vec![1, 9]);
        }
        other => panic!("expected Multiple, got {other:?}"),
    }
}

/// ts: PRs on the same branch name in another repository do not match
#[test]
fn prs_on_the_same_branch_name_in_another_repository_do_not_match() {
    let mut other = summary(9);
    other.url = "https://github.com/other/repo/pull/9".into();
    let outcome =
        reconcile_pull_request_create(&StubGitHub::ready(vec![other, summary(10)]), Path::new("/work"), &intent());
    match outcome {
        PullRequestCreateReconciliation::Adopted(pr) => assert_eq!(pr.number, 10),
        other => panic!("expected Adopted, got {other:?}"),
    }
}

/// ts: an unavailable GitHub lookup keeps the intent pending
#[test]
fn an_unavailable_github_lookup_keeps_the_intent_pending() {
    let gh = StubGitHub {
        status: GitHubPullRequestListStatus {
            availability: ChatPullRequestAvailability::Unauthenticated,
            message: Some("gh auth login required".into()),
            retry_at: None,
            pull_requests: None,
        },
        assert_repo: None,
        panic_on_query: false,
    };
    let outcome = reconcile_pull_request_create(&gh, Path::new("/work"), &intent());
    assert!(matches!(outcome, PullRequestCreateReconciliation::Unavailable { .. }));
}

/// ts: intentMatchesRef compares host + repository only
#[test]
fn intent_matches_ref_compares_host_repository_only() {
    assert!(intent_matches_ref(
        &intent(),
        &ChatPullRequestRef { host: "github.com".into(), repository: "owner/repo".into(), number: 7 }
    ));
    assert!(!intent_matches_ref(
        &intent(),
        &ChatPullRequestRef { host: "ghe.example.com".into(), repository: "owner/repo".into(), number: 7 }
    ));
}

/// ts: malformed expectations stay unavailable without querying GitHub
#[test]
fn malformed_expectations_stay_unavailable_without_querying_github() {
    let mut bad = intent();
    bad.expected_head_sha = Some("invalid".into());
    let mut gh = StubGitHub::ready(vec![summary(1)]);
    gh.panic_on_query = true;
    let outcome = reconcile_pull_request_create(&gh, Path::new("/other-repo"), &bad);
    assert!(matches!(outcome, PullRequestCreateReconciliation::Unavailable { .. }));
}

/// ts: reconciliation pins its lookup to the durable repository after workspace changes
#[test]
fn reconciliation_pins_its_lookup_to_the_durable_repository_after_workspace_changes() {
    let mut gh = StubGitHub::ready(vec![summary(1)]);
    gh.assert_repo = Some("github.com/owner/repo".into());
    let outcome = reconcile_pull_request_create(&gh, Path::new("/other-repo"), &intent());
    assert!(matches!(outcome, PullRequestCreateReconciliation::Adopted(_)));
}
