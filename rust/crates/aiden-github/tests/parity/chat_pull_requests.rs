//! port-of: renderer/shared/chat-pull-requests.test.ts

use aiden_github::chat_pull_requests::{
    ChatPullRequestRef, ChatPullRequestSource, ChatPullRequestState, MAX_CHAT_PULL_REQUEST_LINKS,
    canonical_github_pull_request_url, is_safe_chat_pull_request_chat_id, normalize_chat_pull_request_create_intent,
    normalize_chat_pull_request_link, normalize_github_host, normalize_github_repository_identity,
    parse_expected_head_sha, parse_github_pull_request_url, parse_pull_request_repository, parse_sidebar_chat_ids,
    pull_request_ref_key, pull_request_repository_from_push_endpoint,
};
use serde_json::json;

/// ts: parseGitHubPullRequestUrl resolves canonical host/repository/number
#[test]
fn parse_github_pull_request_url_resolves_canonical_host_repository_number() {
    let parsed = parse_github_pull_request_url("https://github.com/Owner/Repo/pull/123");
    assert_eq!(
        parsed,
        Some(ChatPullRequestRef { host: "github.com".into(), repository: "owner/repo".into(), number: 123 })
    );
}

/// ts: parseGitHubPullRequestUrl accepts GitHub Enterprise hosts
#[test]
fn parse_github_pull_request_url_accepts_github_enterprise_hosts() {
    let parsed = parse_github_pull_request_url("https://ghe.example.com/Team/Service/pull/9");
    assert_eq!(
        parsed,
        Some(ChatPullRequestRef { host: "ghe.example.com".into(), repository: "team/service".into(), number: 9 })
    );
}

/// ts: parseGitHubPullRequestUrl tolerates the /pulls/ listing path shape
#[test]
fn parse_github_pull_request_url_tolerates_the_pulls_listing_path_shape() {
    assert_eq!(
        parse_github_pull_request_url("https://github.com/o/r/pulls/7"),
        Some(ChatPullRequestRef { host: "github.com".into(), repository: "o/r".into(), number: 7 })
    );
}

/// ts: parseGitHubPullRequestUrl rejects non-pull-request shapes
#[test]
fn parse_github_pull_request_url_rejects_non_pull_request_shapes() {
    let rejected = [
        "https://github.com/owner/repo",
        "https://github.com/owner/repo/pull/abc",
        "https://github.com/owner/repo/pull/123/extra",
        "https://github.com/owner/repo/pull/0",
        "https://github.com/owner/repo/issues/12",
        "git@github.com:owner/repo/pull/12",
        "javascript://github.com/owner/repo/pull/1",
        "https://user:pw@github.com/owner/repo/pull/12",
        "",
        "not a url",
    ];
    for url in rejected {
        assert_eq!(parse_github_pull_request_url(url), None, "{url}");
    }
}

/// ts: normalizeGitHubRepositoryIdentity lowercases and drops .git
#[test]
fn normalize_github_repository_identity_lowercases_and_drops_git() {
    assert_eq!(normalize_github_repository_identity("Owner/Repo.GIT").as_deref(), Some("owner/repo"));
    assert_eq!(normalize_github_repository_identity("owner/repo").as_deref(), Some("owner/repo"));
    assert_eq!(normalize_github_repository_identity("a/b/c"), None);
    assert_eq!(normalize_github_repository_identity("no-slash"), None);
    assert_eq!(normalize_github_repository_identity("bad owner/repo"), None);
    assert_eq!(normalize_github_repository_identity("/repo"), None);
}

/// ts: normalizeGitHubHost lowercases and bounds hostnames
#[test]
fn normalize_github_host_lowercases_and_bounds_hostnames() {
    assert_eq!(normalize_github_host("GitHub.COM").as_deref(), Some("github.com"));
    assert_eq!(normalize_github_host("bad host"), None);
    assert_eq!(normalize_github_host("-leading.com"), None);
}

/// ts: canonicalGitHubPullRequestUrl round-trips a parsed ref
#[test]
fn canonical_github_pull_request_url_round_trips_a_parsed_ref() {
    let pr_ref = parse_github_pull_request_url("https://github.com/owner/repo/pull/5").expect("parsed");
    assert_eq!(canonical_github_pull_request_url(&pr_ref), "https://github.com/owner/repo/pull/5");
}

/// ts: pullRequestRefKey identifies (host, repository, number)
#[test]
fn pull_request_ref_key_identifies_host_repository_number() {
    assert_eq!(
        pull_request_ref_key(&ChatPullRequestRef {
            host: "github.com".into(),
            repository: "owner/repo".into(),
            number: 3,
        }),
        "github.com/owner/repo#3"
    );
}

/// ts: normalizeChatPullRequestLink bounds and deduplicates fields
#[test]
fn normalize_chat_pull_request_link_bounds_and_deduplicates_fields() {
    let link = normalize_chat_pull_request_link(&json!({
        "host": "GitHub.com",
        "repository": "Owner/Repo",
        "number": 42,
        "url": "https://github.com/owner/repo/pull/42",
        "source": "manual",
        "linkedAt": 123,
        "snapshot": {
            "title": "Ship it",
            "state": "open",
            "headBranch": "feature/x",
            "baseBranch": "main",
            "headSha": "ABC123",
            "checksState": "passing",
            "syncedAt": 99
        }
    }))
    .expect("valid link");
    assert_eq!(link.host, "github.com");
    assert_eq!(link.repository, "owner/repo");
    assert_eq!(link.snapshot.as_ref().and_then(|s| s.head_sha.as_deref()), Some("abc123"));
    assert_eq!(link.snapshot.as_ref().map(|s| s.state), Some(ChatPullRequestState::Open));

    assert_eq!(
        normalize_chat_pull_request_link(&json!({
            "host": "github.com",
            "repository": "o/r",
            "number": -1,
            "url": "x",
            "linkedAt": 1
        })),
        None
    );
    assert_eq!(
        normalize_chat_pull_request_link(&json!({
            "host": "github.com",
            "repository": "o/r",
            "number": 1,
            "url": "x",
            "source": "bogus",
            "linkedAt": 1
        }))
        .map(|l| l.source),
        Some(ChatPullRequestSource::Manual)
    );
}

/// ts: normalizeChatPullRequestCreateIntent has no pull request number
#[test]
fn normalize_chat_pull_request_create_intent_has_no_pull_request_number() {
    let sha = "a".repeat(40);
    let intent = normalize_chat_pull_request_create_intent(&json!({
        "operationId": "op-1",
        "host": "github.com",
        "repository": "owner/repo",
        "headBranch": "feature/x",
        "baseBranch": "main",
        "expectedHeadSha": sha,
        "title": "Title",
        "requestedAt": 10,
        "number": 999
    }))
    .expect("valid intent");
    let serialized = serde_json::to_value(&intent).expect("serialize");
    assert!(serialized.get("number").is_none());
    assert_eq!(intent.expected_head_sha.as_deref(), Some(sha.as_str()));

    let without_sha = normalize_chat_pull_request_create_intent(&json!({
        "operationId": "op-2",
        "host": "github.com",
        "repository": "owner/repo",
        "headBranch": "feature/x",
        "baseBranch": "main",
        "title": "Title",
        "requestedAt": 10,
        "expectedHeadSha": "not a sha!!"
    }));
    assert_eq!(without_sha, None);

    assert_eq!(
        normalize_chat_pull_request_create_intent(&json!({
            "operationId": "bad op id",
            "host": "github.com",
            "repository": "owner/repo",
            "headBranch": "feature/x",
            "baseBranch": "main",
            "title": "Title",
            "requestedAt": 10
        })),
        None
    );
}

/// ts: isSafeChatPullRequestChatId rejects path-shaped ids
#[test]
fn is_safe_chat_pull_request_chat_id_rejects_path_shaped_ids() {
    assert!(is_safe_chat_pull_request_chat_id("chat-123"));
    assert!(!is_safe_chat_pull_request_chat_id("../escape"));
    assert!(!is_safe_chat_pull_request_chat_id("a/b"));
    assert!(!is_safe_chat_pull_request_chat_id(""));
}

/// ts: parseSidebarChatIds keeps safe unique ids and refuses oversized or non-array input
#[test]
fn parse_sidebar_chat_ids_keeps_safe_unique_ids_and_refuses_oversized_or_non_array_input() {
    assert_eq!(
        parse_sidebar_chat_ids(&json!(["chat-1", "../escape", 7, "chat-1", "chat-2"])).expect("parsed"),
        vec!["chat-1", "chat-2"]
    );
    assert!(parse_sidebar_chat_ids(&json!("chat-1")).is_err());
    let too_many: Vec<String> = (0..501).map(|i| format!("chat-{i}")).collect();
    assert!(parse_sidebar_chat_ids(&json!(too_many)).is_err());
}

/// ts: link cap constant is sane
#[test]
fn link_cap_constant_is_sane() {
    const { assert!(MAX_CHAT_PULL_REQUEST_LINKS >= 16) };
}

/// ts: supplied malformed commit expectations are rejected rather than omitted
#[test]
fn supplied_malformed_commit_expectations_are_rejected_rather_than_omitted() {
    assert_eq!(parse_expected_head_sha(None).expect("none"), None);
    let upper = "A".repeat(40);
    let lower = "a".repeat(40);
    assert_eq!(parse_expected_head_sha(Some(&json!(upper))).expect("valid"), Some(lower));
    let invalid = [
        json!(null),
        json!(""),
        json!(" "),
        json!("not-a-sha"),
        json!("a".repeat(65)),
        json!(format!("{}\n", "a".repeat(40))),
        json!(123),
    ];
    for val in invalid {
        let err = parse_expected_head_sha(Some(&val)).expect_err("should reject");
        assert!(err.contains("expectedHeadSha"), "{err}");
    }
}

/// ts: stored link URL is always derived from its canonical identity
#[test]
fn stored_link_url_is_always_derived_from_its_canonical_identity() {
    let link = normalize_chat_pull_request_link(&json!({
        "host": "github.com",
        "repository": "o/r",
        "number": 1,
        "url": "https://evil.example/other/repo/pull/999",
        "source": "manual",
        "linkedAt": 1
    }))
    .expect("valid link");
    assert_eq!(link.url, "https://github.com/o/r/pull/1");
}

/// ts: push endpoint identity preserves the selected host and repository without credentials
#[test]
fn push_endpoint_identity_preserves_the_selected_host_and_repository_without_credentials() {
    for endpoint in
        ["git@github.com:Fork/Repo.git", "ssh://git@github.com/Fork/Repo.git", "https://github.com/Fork/Repo.git"]
    {
        assert_eq!(pull_request_repository_from_push_endpoint(endpoint).as_deref(), Some("github.com/fork/repo"));
    }
    assert_eq!(
        pull_request_repository_from_push_endpoint("git@ghe.example.com:Team/Repo.git").as_deref(),
        Some("ghe.example.com/team/repo")
    );
    for endpoint in [
        "/tmp/repo",
        "https://token@github.com/a/b",
        "ssh://git@ghe.example:2222/a/b",
        "https://github.com/a/b?token=secret",
    ] {
        assert_eq!(pull_request_repository_from_push_endpoint(endpoint), None);
    }
    assert_eq!(
        parse_pull_request_repository(Some(&json!("github.com/Fork/Repo"))).expect("valid").as_deref(),
        Some("github.com/fork/repo")
    );
    assert!(parse_pull_request_repository(Some(&json!("github.com/a/b/extra"))).is_err());
}
