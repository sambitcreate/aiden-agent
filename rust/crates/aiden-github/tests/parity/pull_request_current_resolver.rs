//! port-of: main/services/pull-request-current-resolver.test.ts

use aiden_github::chat_pull_requests::{
    ChatPullRequestCurrentReason, ChatPullRequestLink, ChatPullRequestSnapshot, ChatPullRequestSource,
    ChatPullRequestState, ChatPullRequestView,
};
use aiden_github::current_resolver::{PullRequestResolverContext, resolve_current_pull_request};

fn make_link(
    number: u64,
    state: ChatPullRequestState,
    head_branch: Option<&str>,
    repository: Option<&str>,
    source: ChatPullRequestSource,
    linked_at: Option<i64>,
) -> ChatPullRequestLink {
    let repo = repository.unwrap_or("owner/repo");
    let branch = head_branch.map(str::to_owned).unwrap_or_else(|| format!("branch-{number}"));
    ChatPullRequestLink {
        host: "github.com".into(),
        repository: repo.into(),
        number,
        url: format!("https://github.com/{repo}/pull/{number}"),
        source,
        linked_at: linked_at.unwrap_or((number as i64) * 100),
        snapshot: Some(ChatPullRequestSnapshot {
            title: format!("PR {number}"),
            state,
            is_draft: None,
            head_branch: branch,
            base_branch: "main".into(),
            head_sha: None,
            author: None,
            review_decision: None,
            mergeable: None,
            checks_state: None,
            synced_at: 50,
        }),
    }
}

fn make_discovered(number: u64) -> ChatPullRequestView {
    ChatPullRequestView {
        host: "github.com".into(),
        repository: "owner/repo".into(),
        number,
        url: format!("https://github.com/owner/repo/pull/{number}"),
        linked: false,
        source: None,
        linked_at: None,
        title: Some("Discovered".into()),
        state: Some(ChatPullRequestState::Open),
        is_draft: None,
        head_branch: Some("feature/x".into()),
        base_branch: Some("main".into()),
        head_sha: None,
        author: None,
        review_decision: None,
        mergeable: None,
        checks_state: None,
        synced_at: None,
    }
}

/// ts: a linked open PR on the checked-out branch beats every recency rule
#[test]
fn a_linked_open_pr_on_the_checked_out_branch_beats_every_recency_rule() {
    let links = vec![
        make_link(5, ChatPullRequestState::Open, None, None, ChatPullRequestSource::Created, Some(500)),
        make_link(3, ChatPullRequestState::Open, Some("feature/x"), None, ChatPullRequestSource::Manual, None),
    ];
    let resolved = resolve_current_pull_request(
        &links,
        &PullRequestResolverContext {
            host: Some("github.com".into()),
            repository: Some("owner/repo".into()),
            branch: Some("feature/x".into()),
            discovered: None,
        },
    );
    assert_eq!(resolved.reason, ChatPullRequestCurrentReason::WorkspaceBranch);
    assert_eq!(resolved.pull_request.as_ref().map(|p| p.number), Some(3));
}

/// ts: an open PR Aiden created wins over a more recent manual open link
#[test]
fn an_open_pr_aiden_created_wins_over_a_more_recent_manual_open_link() {
    let links = vec![
        make_link(9, ChatPullRequestState::Open, None, None, ChatPullRequestSource::Manual, Some(900)),
        make_link(4, ChatPullRequestState::Open, None, None, ChatPullRequestSource::Created, Some(100)),
    ];
    let resolved = resolve_current_pull_request(
        &links,
        &PullRequestResolverContext { branch: Some("unrelated".into()), ..Default::default() },
    );
    assert_eq!(resolved.reason, ChatPullRequestCurrentReason::Created);
    assert_eq!(resolved.pull_request.as_ref().map(|p| p.number), Some(4));
}

/// ts: most recently linked open PR wins when nothing matches the workspace
#[test]
fn most_recently_linked_open_pr_wins_when_nothing_matches_the_workspace() {
    let links = vec![
        make_link(1, ChatPullRequestState::Open, None, None, ChatPullRequestSource::Manual, Some(100)),
        make_link(2, ChatPullRequestState::Open, None, None, ChatPullRequestSource::Manual, Some(200)),
    ];
    let resolved = resolve_current_pull_request(&links, &PullRequestResolverContext::default());
    assert_eq!(resolved.reason, ChatPullRequestCurrentReason::RecentOpen);
    assert_eq!(resolved.pull_request.as_ref().map(|p| p.number), Some(2));
}

/// ts: a merged or closed link still beats workspace discovery
#[test]
fn a_merged_or_closed_link_still_beats_workspace_discovery() {
    let links = vec![make_link(1, ChatPullRequestState::Merged, None, None, ChatPullRequestSource::Manual, None)];
    let resolved = resolve_current_pull_request(
        &links,
        &PullRequestResolverContext {
            host: None,
            repository: Some("owner/repo".into()),
            branch: Some("feature/x".into()),
            discovered: Some(make_discovered(99)),
        },
    );
    assert_eq!(resolved.reason, ChatPullRequestCurrentReason::RecentLinked);
    assert_eq!(resolved.pull_request.as_ref().map(|p| p.number), Some(1));
}

/// ts: with no links the discovered workspace PR is current but stays unlinked
#[test]
fn with_no_links_the_discovered_workspace_pr_is_current_but_stays_unlinked() {
    let resolved = resolve_current_pull_request(
        &[],
        &PullRequestResolverContext {
            host: None,
            repository: Some("owner/repo".into()),
            branch: Some("feature/x".into()),
            discovered: Some(make_discovered(7)),
        },
    );
    assert_eq!(resolved.reason, ChatPullRequestCurrentReason::Discovered);
    assert_eq!(resolved.pull_request.as_ref().map(|p| p.linked), Some(false));
}

/// ts: no links and no discovery resolves to none
#[test]
fn no_links_and_no_discovery_resolves_to_none() {
    let resolved = resolve_current_pull_request(
        &[],
        &PullRequestResolverContext { branch: Some("main".into()), ..Default::default() },
    );
    assert_eq!(resolved.reason, ChatPullRequestCurrentReason::None);
    assert_eq!(resolved.pull_request, None);
}

/// ts: a branch switch changes current without mutating durable links
#[test]
fn a_branch_switch_changes_current_without_mutating_durable_links() {
    let links = vec![
        make_link(1, ChatPullRequestState::Open, Some("feature/x"), None, ChatPullRequestSource::Manual, None),
        make_link(2, ChatPullRequestState::Open, Some("feature/y"), None, ChatPullRequestSource::Manual, None),
    ];
    let before = serde_json::to_string(&links).expect("serialize");
    let on_x = resolve_current_pull_request(
        &links,
        &PullRequestResolverContext {
            repository: Some("owner/repo".into()),
            branch: Some("feature/x".into()),
            ..Default::default()
        },
    );
    let on_y = resolve_current_pull_request(
        &links,
        &PullRequestResolverContext {
            repository: Some("owner/repo".into()),
            branch: Some("feature/y".into()),
            ..Default::default()
        },
    );
    assert_eq!(on_x.pull_request.as_ref().map(|p| p.number), Some(1));
    assert_eq!(on_y.pull_request.as_ref().map(|p| p.number), Some(2));
    assert_eq!(serde_json::to_string(&links).expect("serialize"), before);
}

/// ts: a linked PR in another repository is not a workspace match
#[test]
fn a_linked_pr_in_another_repository_is_not_a_workspace_match() {
    let links = vec![make_link(
        1,
        ChatPullRequestState::Open,
        Some("feature/x"),
        Some("other/repo"),
        ChatPullRequestSource::Manual,
        None,
    )];
    let resolved = resolve_current_pull_request(
        &links,
        &PullRequestResolverContext {
            repository: Some("owner/repo".into()),
            branch: Some("feature/x".into()),
            ..Default::default()
        },
    );
    assert_eq!(resolved.reason, ChatPullRequestCurrentReason::RecentOpen);
    assert_eq!(resolved.pull_request.as_ref().map(|p| p.number), Some(1));
}
