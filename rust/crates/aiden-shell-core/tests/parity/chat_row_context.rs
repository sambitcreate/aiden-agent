//! port-of: renderer/lib/chat-row-context.test.ts

use std::collections::HashSet;

use aiden_shell_core::sidebar::{
    DiscoveredPullRequest, LinkedPullRequest, PullRequestChecksState, PullRequestRef, PullRequestState,
    row_pull_request_label, sidebar_pull_request_chat_ids, sidebar_row_pull_request,
};

fn linked(number: u64) -> LinkedPullRequest {
    LinkedPullRequest {
        reference: PullRequestRef { host: "github.com".into(), repository: "owner/repo".into(), number },
        url: format!("https://github.com/owner/repo/pull/{number}"),
        title: Some(format!("Linked {number}")),
        state: Some(PullRequestState::Open),
        is_draft: None,
        checks_state: Some(PullRequestChecksState::Pending),
    }
}

fn discovered(number: u64) -> DiscoveredPullRequest {
    DiscoveredPullRequest {
        number,
        title: format!("Branch {number}"),
        url: format!("https://github.com/owner/repo/pull/{number}"),
        state: PullRequestState::Open,
        is_draft: None,
        checks_state: Some(PullRequestChecksState::Failing),
    }
}

/// ts: a chat with neither a linked nor a branch PR shows no PR
#[test]
fn neither_shows_none() {
    assert_eq!(sidebar_row_pull_request(None, None, &[]), None);
}

/// ts: a branch PR the chat unlinked does not come back
#[test]
fn unlinked_branch_pr_stays_gone() {
    let dismissed = vec!["github.com/owner/repo#12".to_owned()];
    assert_eq!(sidebar_row_pull_request(None, Some(&discovered(12)), &dismissed), None);
    assert_eq!(sidebar_row_pull_request(None, Some(&discovered(13)), &dismissed).map(|r| r.number), Some(13));
}

/// ts: the branch read refreshes a linked PR's state and checks when it is the same PR
#[test]
fn branch_read_refreshes_same_pr() {
    let branch = DiscoveredPullRequest { is_draft: Some(true), ..discovered(12) };
    let row = sidebar_row_pull_request(Some(&linked(12)), Some(&branch), &[]).unwrap();
    assert_eq!(row.number, 12);
    assert_eq!(row.checks_state, Some(PullRequestChecksState::Failing));
    assert!(row.is_draft);
    assert_eq!(row.title.as_deref(), Some("Branch 12"));
}

/// ts: a different PR on the worktree branch never replaces the chat's linked PR
#[test]
fn different_branch_pr_never_replaces() {
    let row = sidebar_row_pull_request(Some(&linked(12)), Some(&discovered(30)), &[]).unwrap();
    assert_eq!(row.number, 12);
    assert_eq!(row.title.as_deref(), Some("Linked 12"));
}

/// ts: the same number in another repository is a different PR
#[test]
fn same_number_other_repository() {
    let mut other = linked(12);
    other.reference.repository = "other-org/lib".into();
    other.url = "https://github.com/other-org/lib/pull/12".into();
    let branch = DiscoveredPullRequest { state: PullRequestState::Closed, title: "Unrelated".into(), ..discovered(12) };
    let row = sidebar_row_pull_request(Some(&other), Some(&branch), &[]).unwrap();
    assert_eq!(row.state, PullRequestState::Open);
    assert_eq!(row.title.as_deref(), Some("Linked 12"));
}

/// ts: checks from a stored snapshot alone are not shown, since they may be stale
#[test]
fn snapshot_checks_not_shown() {
    let row = sidebar_row_pull_request(Some(&linked(12)), None, &[]).unwrap();
    assert_eq!(row_pull_request_label(&row), "Pull request #12, open");
}

/// ts: a merged linked PR stays merged even if a stale branch read says open
#[test]
fn merged_stays_merged() {
    let merged = LinkedPullRequest { state: Some(PullRequestState::Merged), ..linked(12) };
    let row = sidebar_row_pull_request(Some(&merged), Some(&discovered(12)), &[]).unwrap();
    assert_eq!(row.state, PullRequestState::Merged);
    assert_eq!(row_pull_request_label(&row), "Pull request #12, merged");
}

/// ts: without a linked PR the worktree branch PR is shown
#[test]
fn branch_pr_without_link() {
    let branch = DiscoveredPullRequest { checks_state: Some(PullRequestChecksState::Passing), ..discovered(7) };
    let row = sidebar_row_pull_request(None, Some(&branch), &[]).unwrap();
    assert_eq!(row_pull_request_label(&row), "Pull request #7, open, checks passing");
}

/// ts: labels only mention checks for open, ready PRs
#[test]
fn labels_mention_checks_only_when_ready() {
    let label =
        |pr: LinkedPullRequest| row_pull_request_label(&sidebar_row_pull_request(Some(&pr), None, &[]).unwrap());
    assert_eq!(label(LinkedPullRequest { is_draft: Some(true), ..linked(3) }), "Pull request #3, draft");
    assert_eq!(
        label(LinkedPullRequest { state: Some(PullRequestState::Closed), ..linked(3) }),
        "Pull request #3, closed"
    );
    assert_eq!(label(LinkedPullRequest { checks_state: None, ..linked(3) }), "Pull request #3, open");
}

/// ts: the bounded PR read keeps older chats in expanded groups ahead of newer collapsed ones
#[test]
fn bounded_read_prefers_expanded_groups() {
    let chats = [
        ("new-collapsed", Some("w-collapsed")),
        ("newer-loose", None),
        ("old-expanded", Some("w-open")),
        ("oldest-collapsed", Some("w-collapsed")),
    ];
    let open: HashSet<String> = ["w-open".to_owned()].into();
    assert_eq!(sidebar_pull_request_chat_ids(&chats, &open, 2), ["new-collapsed", "old-expanded"]);
    assert_eq!(sidebar_pull_request_chat_ids(&chats, &HashSet::new(), 2), ["new-collapsed", "newer-loose"]);
}
