//! port-of: main/services/github-pull-request.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_github::api::{CancelToken, GitHubApi, GitHubApiError, GitHubApiOptions, HttpResponse};
use aiden_github::chat_pull_requests::{ChatPullRequestAvailability, ChatPullRequestChecksState, ChatPullRequestState};
use aiden_github::credentials::github_cli_environment;
use aiden_github::fake_server::{FakeCheck, FakeGitHub, FakePullRequest};
use aiden_github::local_repository::{
    LocalGitHubRepository, LocalRepositoryAvailability, LocalRepositoryResult, RepositoryResolver,
};
use aiden_github::pr_graphql::DirectPullRequestReader;
use aiden_github::pr_parse::{
    GitHubPullRequestCheck, GitHubPullRequestCheckStatus, GitHubRepositoryRef, dedupe_github_checks,
    normalize_github_check_status, parse_github_pull_request, rollup_github_checks_state,
};
use aiden_github::pr_reader::{BatchedPullRequestReader, BatchedPullRequestReaderOptions};
use aiden_github::pr_service::{
    CliCommandError, CliCommandResult, GitHubCliRunner, GitHubPullRequestCreateInput, GitHubPullRequestCreateResult,
    GitHubPullRequestService, GitHubPullRequestServiceOptions, ListPullRequestsOptions,
};
use aiden_github::request_gate::GitHubRateLimitGate;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::{ManualClock, RecordingTransport, env_map, fixed_creds};

const T0: i64 = 1_791_374_400_000;

fn pr(number: u64) -> FakePullRequest {
    FakePullRequest {
        repository: "acme/app".into(),
        number,
        title: format!("Change {number}"),
        state: "OPEN".into(),
        is_draft: false,
        head_ref_name: "feature/login".into(),
        base_ref_name: "main".into(),
        head_ref_oid: "a".repeat(40),
        head_owner: "acme".into(),
        checks: vec![FakeCheck { name: "test".into(), status: "COMPLETED".into(), conclusion: Some("SUCCESS".into()) }],
        created_at: T0 - (number as i64) * 1_000,
        updated_at: T0 - (number as i64) * 1_000,
    }
}

struct FixedRepo(LocalRepositoryResult);
impl RepositoryResolver for FixedRepo {
    fn resolve(&self, _cwd: &Path) -> LocalRepositoryResult {
        self.0.clone()
    }
}

fn default_local() -> LocalGitHubRepository {
    LocalGitHubRepository {
        host: "github.com".into(),
        owner: "acme".into(),
        name: "app".into(),
        branch: Some("feature/login".into()),
        head_branch: Some("feature/login".into()),
        head_owner: Some("acme".into()),
        head_sha: None,
    }
}

struct SetupOpts {
    prs: Vec<FakePullRequest>,
    local: LocalRepositoryResult,
    tokens: Vec<(&'static str, &'static str)>,
    runner: Option<GitHubCliRunner>,
    binary: Option<String>,
    create_timeout_ms: Option<u64>,
    max_buffer_bytes: Option<usize>,
}

impl Default for SetupOpts {
    fn default() -> Self {
        Self {
            prs: vec![],
            local: LocalRepositoryResult::Ok(default_local()),
            tokens: vec![("github.com", "token-a")],
            runner: None,
            binary: None,
            create_timeout_ms: None,
            max_buffer_bytes: None,
        }
    }
}

fn setup(opts: SetupOpts) -> (GitHubPullRequestService, Arc<FakeGitHub>, Arc<RecordingTransport>, Arc<ManualClock>) {
    let clock = ManualClock::new(T0);
    let github = FakeGitHub::new("github.com", vec!["acme/app".into(), "me/app".into()], opts.prs, Some(clock.clone()));
    let gh_cb = Arc::clone(&github);
    let transport = RecordingTransport::new(move |_, req| Ok(gh_cb.answer(req)));
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&opts.tokens),
        gate: Some(Arc::new(GitHubRateLimitGate::new(Some(clock.clone()), None))),
        transport: Some(transport.clone()),
        clock: Some(clock.clone()),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    let bin = opts.binary.unwrap_or_else(|| "gh".into());
    let service = GitHubPullRequestService::new(GitHubPullRequestServiceOptions {
        reader: Arc::new(DirectPullRequestReader::new(api)),
        repositories: Arc::new(FixedRepo(opts.local)),
        runner: opts.runner,
        resolve_binary: Some(Arc::new(move || bin.clone())),
        create_timeout_ms: opts.create_timeout_ms,
        max_buffer_bytes: opts.max_buffer_bytes,
    });
    (service, github, transport, clock)
}

/// ts: normalizes GitHub status checks and conclusions
#[test]
fn normalizes_github_status_checks_and_conclusions() {
    assert_eq!(
        normalize_github_check_status(&json!({ "status": "IN_PROGRESS" })),
        GitHubPullRequestCheckStatus::Pending
    );
    assert_eq!(
        normalize_github_check_status(&json!({ "conclusion": "SUCCESS" })),
        GitHubPullRequestCheckStatus::Success
    );
    assert_eq!(
        normalize_github_check_status(&json!({ "conclusion": "ACTION_REQUIRED" })),
        GitHubPullRequestCheckStatus::ActionRequired
    );
    assert_eq!(
        normalize_github_check_status(&json!({ "conclusion": "TIMED_OUT" })),
        GitHubPullRequestCheckStatus::Failure
    );
    assert_eq!(
        normalize_github_check_status(&json!({ "conclusion": "CANCELLED" })),
        GitHubPullRequestCheckStatus::Cancelled
    );
    assert_eq!(
        normalize_github_check_status(&json!({ "conclusion": "SKIPPED" })),
        GitHubPullRequestCheckStatus::Skipped
    );
    assert_eq!(normalize_github_check_status(&json!({ "state": "EXPECTED" })), GitHubPullRequestCheckStatus::Pending);
    assert_eq!(normalize_github_check_status(&json!({ "conclusion": "STALE" })), GitHubPullRequestCheckStatus::Neutral);
}

/// ts: dedupes rerun checks by workflow and check name while preserving row position
#[test]
fn dedupes_rerun_checks_by_workflow_and_check_name_while_preserving_row_position() {
    let raw = [
        json!({ "name": "test", "workflowName": "CI", "conclusion": "FAILURE", "startedAt": "2026-01-01T00:00:00Z", "detailsUrl": "https://example.test/old" }),
        json!({ "name": "lint", "workflowName": "CI", "conclusion": "SUCCESS", "startedAt": "2026-01-01T00:00:01Z" }),
        json!({ "name": "test", "workflowName": "CI", "status": "IN_PROGRESS", "startedAt": "2026-01-01T00:00:02Z", "detailsUrl": "https://example.test/new" }),
    ];
    let refs: Vec<&Value> = raw.iter().collect();
    let checks = dedupe_github_checks(&refs);
    let summary: Vec<_> = checks.iter().map(|c| (c.name.as_str(), c.status, c.url.as_deref())).collect();
    assert_eq!(
        summary,
        vec![
            ("test", GitHubPullRequestCheckStatus::Pending, Some("https://example.test/new")),
            ("lint", GitHubPullRequestCheckStatus::Success, None),
        ]
    );
}

/// ts: queued reruns replace older completed failures before timestamps regardless of rollup order
#[test]
fn queued_reruns_replace_older_completed_failures_before_timestamps_regardless_of_rollup_order() {
    let completed =
        json!({ "name": "test", "workflowName": "CI", "conclusion": "FAILURE", "completedAt": "2026-01-01T00:00:00Z" });
    let queued = json!({ "name": "test", "workflowName": "CI", "status": "QUEUED" });
    for order in [vec![&completed, &queued], vec![&queued, &completed]] {
        let checks = dedupe_github_checks(&order);
        let mapped: Vec<_> = checks.iter().map(|c| (c.name.as_str(), c.status)).collect();
        assert_eq!(mapped, vec![("test", GitHubPullRequestCheckStatus::Pending)]);
    }
}

/// ts: qualifies same-named checks from different workflows
#[test]
fn qualifies_same_named_checks_from_different_workflows() {
    let raw = [
        json!({ "name": "test", "workflowName": "macOS", "conclusion": "SUCCESS", "startedAt": "2026-01-01T00:00:00Z" }),
        json!({ "name": "test", "workflowName": "Linux", "conclusion": "FAILURE", "startedAt": "2026-01-01T00:00:01Z" }),
    ];
    let refs: Vec<&Value> = raw.iter().collect();
    let checks = dedupe_github_checks(&refs);
    let names: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["macOS / test", "Linux / test"]);
    assert_eq!(rollup_github_checks_state(&checks), Some(ChatPullRequestChecksState::Failing));
}

/// ts: rollup treats no checks as absent and cancelled checks as non-passing
#[test]
fn rollup_treats_no_checks_as_absent_and_cancelled_checks_as_non_passing() {
    let mk = |name: &str, status: GitHubPullRequestCheckStatus| GitHubPullRequestCheck {
        name: name.into(),
        status,
        description: None,
        url: None,
    };
    assert_eq!(rollup_github_checks_state(&[]), None);
    assert_eq!(
        rollup_github_checks_state(&[mk("lint", GitHubPullRequestCheckStatus::Success)]),
        Some(ChatPullRequestChecksState::Passing)
    );
    assert_eq!(
        rollup_github_checks_state(&[mk("lint", GitHubPullRequestCheckStatus::ActionRequired)]),
        Some(ChatPullRequestChecksState::Pending)
    );
    assert_eq!(
        rollup_github_checks_state(&[mk("lint", GitHubPullRequestCheckStatus::Failure)]),
        Some(ChatPullRequestChecksState::Failing)
    );
    assert_eq!(
        rollup_github_checks_state(&[mk("lint", GitHubPullRequestCheckStatus::Cancelled)]),
        Some(ChatPullRequestChecksState::Failing)
    );
    assert_eq!(
        rollup_github_checks_state(&[
            mk("lint", GitHubPullRequestCheckStatus::Success),
            mk("test", GitHubPullRequestCheckStatus::Cancelled),
        ]),
        Some(ChatPullRequestChecksState::Failing)
    );
}

/// ts: parses gh pr view statusCheckRollup into the renderer-safe summary
#[test]
fn parses_gh_pr_view_status_check_rollup_into_the_renderer_safe_summary() {
    let parsed = parse_github_pull_request(
        &json!({
            "number": 42,
            "title": "Add source control checks",
            "url": "https://github.com/acme/app/pull/42",
            "state": "OPEN",
            "isDraft": false,
            "headRefName": "feature/source-control",
            "baseRefName": "main",
            "statusCheckRollup": {
                "contexts": {
                    "nodes": [
                        { "name": "typecheck", "conclusion": "SUCCESS", "detailsUrl": "https://example.test/typecheck" },
                        { "context": "test", "conclusion": "FAILURE", "description": "Unit tests failed" }
                    ]
                }
            }
        })
        .to_string(),
    )
    .expect("parsed");
    assert_eq!(parsed.number, 42);
    assert_eq!(parsed.state, ChatPullRequestState::Open);
    assert_eq!(parsed.checks_state, Some(ChatPullRequestChecksState::Failing));
    let rows: Vec<_> =
        parsed.checks.iter().map(|c| (c.name.as_str(), c.status, c.description.as_deref(), c.url.as_deref())).collect();
    assert_eq!(
        rows,
        vec![
            ("typecheck", GitHubPullRequestCheckStatus::Success, None, Some("https://example.test/typecheck")),
            ("test", GitHubPullRequestCheckStatus::Failure, Some("Unit tests failed"), None),
        ]
    );
}

/// ts: parses flat statusCheckRollup contexts and drops unsafe URLs
#[test]
fn parses_flat_status_check_rollup_contexts_and_drops_unsafe_urls() {
    let parsed = parse_github_pull_request(
        &json!({
            "number": 43,
            "title": "Flattened checks",
            "url": "https://github.com/acme/app/pull/43",
            "state": "OPEN",
            "headRefName": "feature/flat",
            "baseRefName": "main",
            "statusCheckRollup": {
                "contexts": [
                    { "name": "safe", "conclusion": "SUCCESS", "detailsUrl": "https://checks.example.test/run" },
                    { "name": "unsafe", "conclusion": "FAILURE", "detailsUrl": "javascript:alert(1)" },
                    { "name": "credentials", "conclusion": "SUCCESS", "detailsUrl": "https://user:pass@example.test/run" }
                ]
            }
        })
        .to_string(),
    )
    .expect("parsed");
    let rows: Vec<_> = parsed.checks.iter().map(|c| (c.name.as_str(), c.status, c.url.as_deref())).collect();
    assert_eq!(
        rows,
        vec![
            ("safe", GitHubPullRequestCheckStatus::Success, Some("https://checks.example.test/run")),
            ("unsafe", GitHubPullRequestCheckStatus::Failure, None),
            ("credentials", GitHubPullRequestCheckStatus::Success, None),
        ]
    );
}

/// ts: sanitizes check text before dedupe keys and renderer output
#[test]
fn sanitizes_check_text_before_dedupe_keys_and_renderer_output() {
    let raw = [
        json!({ "workflowName": "A", "name": "B\u{0000}C", "conclusion": "FAILURE", "startedAt": "2026-01-01T00:00:00Z" }),
        json!({ "workflowName": "A\u{0000}B", "name": "C", "conclusion": "SUCCESS", "startedAt": "2026-01-01T00:00:01Z" }),
    ];
    let refs: Vec<&Value> = raw.iter().collect();
    let checks = dedupe_github_checks(&refs);
    let rows: Vec<_> = checks.iter().map(|c| (c.name.as_str(), c.status)).collect();
    assert_eq!(
        rows,
        vec![("B C", GitHubPullRequestCheckStatus::Failure), ("C", GitHubPullRequestCheckStatus::Success)]
    );
    assert_eq!(rollup_github_checks_state(&checks), Some(ChatPullRequestChecksState::Failing));
}

/// ts: rollup uses every check even when the renderer row list is capped
#[test]
fn rollup_uses_every_check_even_when_the_renderer_row_list_is_capped() {
    let checks: Vec<Value> = (0..101)
        .map(|i| json!({ "name": format!("check-{i}"), "conclusion": if i == 100 { "FAILURE" } else { "SUCCESS" } }))
        .collect();
    let parsed = parse_github_pull_request(
        &json!({
            "number": 44,
            "title": "Many checks",
            "url": "https://github.com/acme/app/pull/44",
            "state": "OPEN",
            "headRefName": "feature/many-checks",
            "baseRefName": "main",
            "statusCheckRollup": checks
        })
        .to_string(),
    )
    .expect("parsed");
    assert_eq!(parsed.checks.len(), 100);
    assert_eq!(parsed.checks_state, Some(ChatPullRequestChecksState::Failing));
}

/// ts: the current branch's pull request is read from GitHub's API without gh
#[test]
fn the_current_branch_pull_request_is_read_from_github_api_without_gh() {
    let (service, _, transport, _) = setup(SetupOpts { prs: vec![pr(7)], ..Default::default() });
    let status = service.current_pull_request(Path::new("/repo"), None, false).expect("ok");
    assert_eq!(status.availability, ChatPullRequestAvailability::Ready);
    let found = status.pull_request.expect("pr");
    assert_eq!(found.number, 7);
    assert_eq!(found.checks_state, Some(ChatPullRequestChecksState::Passing));
    assert_eq!(found.url, "https://github.com/acme/app/pull/7");
    let reqs = transport.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].url, "https://api.github.com/graphql");
    assert_eq!(reqs[0].headers.get("Authorization").map(String::as_str), Some("Bearer token-a"));
    assert_eq!(
        reqs[0].json.as_ref().map(|j| &j["variables"]),
        Some(&json!({ "o0": "acme", "n0": "app", "h0": "feature/login" }))
    );
}

/// ts: current branch lookup ignores same-named branches from other forks and prefers open PRs
#[test]
fn current_branch_lookup_ignores_same_named_branches_from_other_forks_and_prefers_open_prs() {
    let mut p1 = pr(1);
    p1.head_owner = "someone-else".into();
    p1.created_at = T0;
    let mut p2 = pr(2);
    p2.head_owner = "me".into();
    p2.state = "CLOSED".into();
    p2.created_at = T0 - 10;
    let mut p3 = pr(3);
    p3.head_owner = "me".into();
    p3.state = "OPEN".into();
    p3.created_at = T0 - 20;
    let mut local = default_local();
    local.head_owner = Some("me".into());
    let (service, _, _, _) =
        setup(SetupOpts { prs: vec![p1, p2, p3], local: LocalRepositoryResult::Ok(local), ..Default::default() });
    assert_eq!(
        service.current_pull_request(Path::new("/repo"), None, false).expect("ok").pull_request.map(|p| p.number),
        Some(3)
    );
}

/// ts: repository status reports the branch name the checkout pushes to
#[test]
fn repository_status_reports_the_branch_name_the_checkout_pushes_to() {
    let mut local = default_local();
    local.branch = Some("feature".into());
    local.head_branch = Some("user-feature".into());
    let (service, _, _, _) = setup(SetupOpts { local: LocalRepositoryResult::Ok(local), ..Default::default() });
    let status = service.resolve_repository(Path::new("/repo"), None, None, false).expect("ok");
    assert_eq!(status.availability, ChatPullRequestAvailability::Ready);
    assert_eq!(status.head_branch.as_deref(), Some("user-feature"));
}

/// ts: a branch with no pull request and a detached HEAD are both no-pull-request
#[test]
fn a_branch_with_no_pull_request_and_a_detached_head_are_both_no_pull_request() {
    let (none, _, _, _) = setup(SetupOpts::default());
    assert_eq!(
        none.current_pull_request(Path::new("/repo"), None, false).expect("ok").availability,
        ChatPullRequestAvailability::NoPullRequest
    );
    let mut local = default_local();
    local.branch = None;
    local.head_branch = None;
    let (detached, _, transport, _) =
        setup(SetupOpts { local: LocalRepositoryResult::Ok(local), ..Default::default() });
    assert_eq!(
        detached.current_pull_request(Path::new("/repo"), None, false).expect("ok").availability,
        ChatPullRequestAvailability::NoPullRequest
    );
    assert!(transport.requests().is_empty());
}

/// ts: local repository failures surface without calling GitHub
#[test]
fn local_repository_failures_surface_without_calling_github() {
    let (service, _, transport, _) = setup(SetupOpts {
        local: LocalRepositoryResult::Err {
            availability: LocalRepositoryAvailability::NotGithub,
            message: "This repository's remote is not hosted on GitHub.".into(),
        },
        ..Default::default()
    });
    let status = service.current_pull_request(Path::new("/repo"), None, false).expect("ok");
    assert_eq!(status.availability, ChatPullRequestAvailability::NotGithub);
    assert_eq!(status.message.as_deref(), Some("This repository's remote is not hosted on GitHub."));
    assert!(transport.requests().is_empty());
}

/// ts: a missing credential and a rejected credential map to unauthenticated
#[test]
fn a_missing_credential_and_a_rejected_credential_map_to_unauthenticated() {
    let (missing, _, transport, _) = setup(SetupOpts { tokens: vec![], ..Default::default() });
    assert_eq!(
        missing.current_pull_request(Path::new("/repo"), None, false).expect("ok").availability,
        ChatPullRequestAvailability::Unauthenticated
    );
    assert!(transport.requests().is_empty());

    let (rejected, github, _, _) = setup(SetupOpts::default());
    github.set_script(Some(Arc::new(|_, _| {
        Some(HttpResponse {
            status: 401,
            headers: BTreeMap::new(),
            body: json!({ "message": "Bad credentials" }).to_string(),
        })
    })));
    let status = rejected.current_pull_request(Path::new("/repo"), None, false).expect("ok");
    assert_eq!(status.availability, ChatPullRequestAvailability::Unauthenticated);
    assert!(status.message.unwrap_or_default().contains("gh auth login --hostname github.com"));
}

/// ts: a rate limit reports when reads resume and later reads wait for it locally
#[test]
fn a_rate_limit_reports_when_reads_resume_and_later_reads_wait_for_it_locally() {
    let (service, github, transport, clock) = setup(SetupOpts { prs: vec![pr(7)], ..Default::default() });
    let reset_seconds = (T0 + 15 * 60_000) / 1_000;
    let reset_str = reset_seconds.to_string();
    github.set_script(Some(Arc::new(move |_, _| {
        let mut h = BTreeMap::new();
        h.insert("x-ratelimit-remaining".into(), "0".into());
        h.insert("x-ratelimit-reset".into(), reset_str.clone());
        Some(HttpResponse {
            status: 403,
            headers: h,
            body: json!({ "message": "API rate limit exceeded" }).to_string(),
        })
    })));

    let limited = service.current_pull_request(Path::new("/repo"), None, false).expect("ok");
    assert_eq!(limited.availability, ChatPullRequestAvailability::RateLimited);
    assert_eq!(limited.retry_at, Some(reset_seconds * 1_000));

    github.set_script(None);
    clock.advance(60_000);
    let still_paused = service.get_pull_request(Path::new("/repo"), "acme/app", 7, None, true).expect("ok");
    assert_eq!(still_paused.availability, ChatPullRequestAvailability::RateLimited);
    assert_eq!(still_paused.retry_at, Some(reset_seconds * 1_000));
    assert_eq!(transport.requests().len(), 1);

    clock.advance(15 * 60_000);
    assert_eq!(
        service.current_pull_request(Path::new("/repo"), None, false).expect("ok").availability,
        ChatPullRequestAvailability::Ready
    );
    assert_eq!(transport.requests().len(), 2);
}

/// ts: explicit selectors read the named repository, including on enterprise hosts
#[test]
fn explicit_selectors_read_the_named_repository_including_on_enterprise_hosts() {
    let mut p9 = pr(9);
    p9.repository = "me/app".into();
    let (service, _, transport, _) = setup(SetupOpts {
        tokens: vec![("github.com", "token-a"), ("ghe.example", "token-b")],
        prs: vec![p9],
        ..Default::default()
    });
    let repo = service.resolve_repository(Path::new("/repo"), None, Some("github.com/me/app"), false).expect("ok");
    assert_eq!(repo.availability, ChatPullRequestAvailability::Ready);
    assert_eq!(
        repo.repository,
        Some(GitHubRepositoryRef { host: "github.com".into(), name_with_owner: "me/app".into() })
    );

    let found = service
        .find_for_branch_with_options(Path::new("/repo"), "feature/login", None, Some("github.com/me/app"), false)
        .expect("ok");
    let nums: Vec<u64> = found.pull_requests.unwrap_or_default().into_iter().map(|p| p.number).collect();
    assert_eq!(nums, vec![9]);

    let _ = service.get_pull_request(Path::new("/repo"), "ghe.example/acme/app", 1, None, false).expect("ok");
    let reqs = transport.requests();
    let last = reqs.last().expect("req");
    assert_eq!(last.url, "https://ghe.example/api/graphql");
    assert_eq!(last.headers.get("Authorization").map(String::as_str), Some("Bearer token-b"));
}

/// ts: a pasted URL is read by its repository and number; unknown PRs are errors
#[test]
fn a_pasted_url_is_read_by_its_repository_and_number_unknown_prs_are_errors() {
    let (service, _, transport, _) = setup(SetupOpts { prs: vec![pr(7)], ..Default::default() });
    let found = service
        .get_pull_request_by_url(Path::new("/repo"), "https://github.com/Acme/App/pull/7", None, false)
        .expect("ok");
    assert_eq!(found.pull_request.map(|p| p.url).as_deref(), Some("https://github.com/acme/app/pull/7"));

    let missing = service
        .get_pull_request_by_url(Path::new("/repo"), "https://github.com/acme/app/pull/404", None, false)
        .expect("ok");
    assert_eq!(missing.availability, ChatPullRequestAvailability::Error);
    assert_eq!(missing.message.as_deref(), Some("GitHub could not find pull request #404 in acme/app."));
    assert_eq!(
        service.get_pull_request_by_url(Path::new("/repo"), "not a url", None, false).expect("ok").availability,
        ChatPullRequestAvailability::Error
    );
    assert_eq!(
        service
            .get_pull_request_by_url(Path::new("/repo"), "https://unknown.example/acme/app/pull/7", None, false)
            .expect("ok")
            .availability,
        ChatPullRequestAvailability::Unauthenticated
    );
    assert_eq!(transport.requests().len(), 2);
}

/// ts: a truncated branch listing is unavailable for reconciliation
#[test]
fn a_truncated_branch_listing_is_unavailable_for_reconciliation() {
    let prs: Vec<FakePullRequest> = (1..=30)
        .map(|i| {
            let mut p = pr(i);
            p.state = "CLOSED".into();
            p
        })
        .collect();
    let (service, _, _, _) = setup(SetupOpts { prs, ..Default::default() });
    assert_eq!(
        service
            .find_for_branch_with_options(Path::new("/workspace"), "feature/login", None, None, false)
            .expect("ok")
            .availability,
        ChatPullRequestAvailability::Error
    );
}

/// ts: the chooser list filters by state and caps the page
#[test]
fn the_chooser_list_filters_by_state_and_caps_the_page() {
    let mut p1 = pr(1);
    p1.head_ref_name = "a".into();
    let mut p2 = pr(2);
    p2.head_ref_name = "b".into();
    p2.state = "MERGED".into();
    let mut p3 = pr(3);
    p3.head_ref_name = "c".into();
    let (service, _, _, _) = setup(SetupOpts { prs: vec![p1, p2, p3], ..Default::default() });

    let open = service
        .list_pull_requests(
            Path::new("/repo"),
            ListPullRequestsOptions { state: Some("open".into()), limit: Some(1), ..Default::default() },
            None,
        )
        .expect("ok");
    assert_eq!(open.pull_requests.unwrap_or_default().into_iter().map(|p| p.number).collect::<Vec<_>>(), vec![1]);

    let merged = service
        .list_pull_requests(
            Path::new("/repo"),
            ListPullRequestsOptions {
                state: Some("merged".into()),
                head_branch: Some("b".into()),
                ..Default::default()
            },
            None,
        )
        .expect("ok");
    assert_eq!(merged.pull_requests.unwrap_or_default().into_iter().map(|p| p.number).collect::<Vec<_>>(), vec![2]);
}

/// ts: creation shells out to gh with the explicit repository and reads the PR back from the API
#[test]
fn creation_shells_out_to_gh_with_the_explicit_repository_and_reads_the_pr_back_from_the_api() {
    let calls = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let calls_cb = Arc::clone(&calls);
    let clock = ManualClock::new(T0);
    let github = FakeGitHub::new("github.com", vec!["acme/app".into(), "me/app".into()], vec![], Some(clock.clone()));
    let gh_for_runner = Arc::clone(&github);
    let gh_for_transport = Arc::clone(&github);
    let transport = RecordingTransport::new(move |_, req| Ok(gh_for_transport.answer(req)));
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "token-a")]),
        gate: None,
        transport: Some(transport),
        clock: Some(clock),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    let service = GitHubPullRequestService::new(GitHubPullRequestServiceOptions {
        reader: Arc::new(DirectPullRequestReader::new(api)),
        repositories: Arc::new(FixedRepo(LocalRepositoryResult::Ok(default_local()))),
        runner: Some(Arc::new(move |_cwd, args, _bin, _timeout, _max, _cancel| {
            calls_cb.lock().expect("lock").push(args.to_vec());
            let mut p12 = pr(12);
            p12.repository = "me/app".into();
            gh_for_runner.push_pull_request(p12);
            Ok(CliCommandResult { stdout: "https://github.com/me/app/pull/12\n".into(), stderr: String::new() })
        })),
        resolve_binary: Some(Arc::new(|| "gh".into())),
        create_timeout_ms: None,
        max_buffer_bytes: None,
    });

    let res = service
        .create_pull_request(
            Path::new("/workspace"),
            &GitHubPullRequestCreateInput {
                title: "Title".into(),
                head_branch: Some("feature/login".into()),
                repository: Some("github.com/me/app".into()),
                ..Default::default()
            },
            None,
        )
        .expect("ok");
    match res {
        GitHubPullRequestCreateResult::Created { pull_request } => assert_eq!(pull_request.number, 12),
        other => panic!("expected Created, got {other:?}"),
    }
    let recorded = calls.lock().expect("lock");
    assert_eq!(&recorded[0][recorded[0].len() - 2..], &["-R", "github.com/me/app"]);
}

/// ts: ambiguous create failures are unknown; missing tools are definite failures
#[test]
fn ambiguous_create_failures_are_unknown_missing_tools_are_definite_failures() {
    let (timed_out, _, _, _) = setup(SetupOpts {
        runner: Some(Arc::new(|_, _, _, _, _, _| {
            Err(CliCommandError {
                message: "Command failed: gh pr create".into(),
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                killed: true,
                aborted: false,
            })
        })),
        ..Default::default()
    });
    assert!(matches!(
        timed_out
            .create_pull_request(
                Path::new("/repo"),
                &GitHubPullRequestCreateInput { title: "T".into(), ..Default::default() },
                None
            )
            .expect("ok"),
        GitHubPullRequestCreateResult::Unknown { .. }
    ));

    let (missing, _, _, _) = setup(SetupOpts {
        runner: Some(Arc::new(|_, _, _, _, _, _| {
            Err(CliCommandError {
                message: "spawn gh ENOENT".into(),
                code: Some("ENOENT".into()),
                stdout: String::new(),
                stderr: String::new(),
                killed: false,
                aborted: false,
            })
        })),
        ..Default::default()
    });
    assert!(matches!(
        missing
            .create_pull_request(
                Path::new("/repo"),
                &GitHubPullRequestCreateInput { title: "T".into(), ..Default::default() },
                None
            )
            .expect("ok"),
        GitHubPullRequestCreateResult::Failed { availability: ChatPullRequestAvailability::MissingTool, .. }
    ));
}

fn fake_gh_cli(body: &str) -> (TempDir, String) {
    let dir = TempDir::new().expect("tempdir");
    let bin = dir.path().join("gh");
    fs::write(&bin, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("chmod");
    let bin_str = bin.to_string_lossy().into_owned();
    (dir, bin_str)
}

fn process_running(pid: i32) -> bool {
    rustix::process::Pid::from_raw(pid).is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
}

/// ts: a timed-out gh create also stops the helpers it started
#[test]
fn a_timed_out_gh_create_also_stops_the_helpers_it_started() {
    let (dir, binary) = fake_gh_cli(
        r#"sh -c 'trap "" TERM; echo $$ > "$0/helper.pid"; while [ -e "$0/helper.pid" ]; do sleep 0.05; done' "$(dirname "$0")" >/dev/null 2>&1 &
sleep 30"#,
    );
    let (service, _, _, _) =
        setup(SetupOpts { binary: Some(binary), create_timeout_ms: Some(500), ..Default::default() });
    let result = service
        .create_pull_request(
            Path::new("/tmp"),
            &GitHubPullRequestCreateInput { title: "T".into(), ..Default::default() },
            None,
        )
        .expect("ok");
    match result {
        GitHubPullRequestCreateResult::Unknown { message } => {
            assert!(message.contains("did not answer within 1 seconds"), "{message}");
        }
        other => panic!("expected Unknown, got {other:?}"),
    }
    let pid: i32 = fs::read_to_string(dir.path().join("helper.pid")).expect("pid").trim().parse().expect("int");
    assert!(pid > 0);
    assert!(!process_running(pid), "the helper must not outlive the cancelled create");
}

/// ts: gh that exits 0 while a helper still holds its output reports the created PR, not a timeout
#[test]
fn gh_that_exits_0_while_a_helper_still_holds_its_output_reports_the_created_pr_not_a_timeout() {
    let (dir, binary) = fake_gh_cli(
        r#"sleep 30 &
echo $! > "$(dirname "$0")/helper.pid"
echo https://github.com/me/app/pull/12
exit 0"#,
    );
    let mut p12 = pr(12);
    p12.repository = "me/app".into();
    let (service, _, _, _) =
        setup(SetupOpts { prs: vec![p12], binary: Some(binary), create_timeout_ms: Some(1_200), ..Default::default() });
    let result = service
        .create_pull_request(
            Path::new("/tmp"),
            &GitHubPullRequestCreateInput {
                title: "T".into(),
                repository: Some("github.com/me/app".into()),
                ..Default::default()
            },
            None,
        )
        .expect("ok");
    assert!(matches!(result, GitHubPullRequestCreateResult::Created { .. }), "{result:?}");
    let pid: i32 = fs::read_to_string(dir.path().join("helper.pid")).expect("pid").trim().parse().expect("int");
    assert!(!process_running(pid), "the helper holding the pipe is stopped with gh's group");
}

/// rust-only: the helper left gh's group, so the kill does not reach it and the output stays open
#[test]
fn a_helper_in_its_own_group_that_holds_the_output_does_not_hold_the_create() {
    let (dir, binary) = fake_gh_cli(
        r#"set -m
sleep 60 &
echo $! > "$(dirname "$0")/helper.pid"
echo https://github.com/me/app/pull/12
exit 0"#,
    );
    let mut p12 = pr(12);
    p12.repository = "me/app".into();
    let (service, _, _, _) =
        setup(SetupOpts { prs: vec![p12], binary: Some(binary), create_timeout_ms: Some(1_200), ..Default::default() });
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let input = GitHubPullRequestCreateInput {
            title: "T".into(),
            repository: Some("github.com/me/app".into()),
            ..Default::default()
        };
        done.send(service.create_pull_request(Path::new("/tmp"), &input, None)).ok();
    });
    let result = answer.recv_timeout(std::time::Duration::from_secs(20));
    let pid: i32 = fs::read_to_string(dir.path().join("helper.pid")).expect("pid").trim().parse().expect("int");
    let helper = rustix::process::Pid::from_raw(pid).expect("pid");
    assert!(process_running(pid), "the helper must outlive gh's group for this test");
    rustix::process::kill_process(helper, rustix::process::Signal::KILL).expect("stop the helper");
    let result = result.expect("the create waits for the helper's output").expect("ok");
    assert!(matches!(result, GitHubPullRequestCreateResult::Created { .. }), "{result:?}");
}

/// ts: gh exit failures keep their stderr for classification
#[test]
fn gh_exit_failures_keep_their_stderr_for_classification() {
    let (_dir, binary) = fake_gh_cli(
        r#"echo "To get started with GitHub CLI, please run:  gh auth login" >&2
exit 4"#,
    );
    let (service, _, _, _) = setup(SetupOpts { binary: Some(binary), ..Default::default() });
    let res = service
        .create_pull_request(
            Path::new("/tmp"),
            &GitHubPullRequestCreateInput { title: "T".into(), ..Default::default() },
            None,
        )
        .expect("ok");
    assert!(matches!(
        res,
        GitHubPullRequestCreateResult::Failed { availability: ChatPullRequestAvailability::Unauthenticated, .. }
    ));

    let (missing, _, _, _) = setup(SetupOpts { binary: Some("/nonexistent/aiden-gh".into()), ..Default::default() });
    let res2 = missing
        .create_pull_request(
            Path::new("/tmp"),
            &GitHubPullRequestCreateInput { title: "T".into(), ..Default::default() },
            None,
        )
        .expect("ok");
    assert!(matches!(
        res2,
        GitHubPullRequestCreateResult::Failed { availability: ChatPullRequestAvailability::MissingTool, .. }
    ));
}

/// ts: a long stdout does not use up the budget for gh's stderr
#[test]
fn a_long_stdout_does_not_use_up_the_budget_for_gh_stderr() {
    let (_dir, binary) = fake_gh_cli("printf '%0900d' 0\nprintf 'please run:  gh auth login\\n%0200d' 0 >&2\nexit 4");
    let (service, _, _, _) =
        setup(SetupOpts { binary: Some(binary), max_buffer_bytes: Some(1_000), ..Default::default() });
    let res = service
        .create_pull_request(
            Path::new("/tmp"),
            &GitHubPullRequestCreateInput { title: "T".into(), ..Default::default() },
            None,
        )
        .expect("ok");
    assert!(matches!(
        res,
        GitHubPullRequestCreateResult::Failed { availability: ChatPullRequestAvailability::Unauthenticated, .. }
    ));
}

/// ts: create failures shown to the renderer drop credentials and workspace paths
#[test]
fn create_failures_shown_to_the_renderer_drop_credentials_and_workspace_paths() {
    let (service, _, _, _) = setup(SetupOpts {
        runner: Some(Arc::new(|_, _, _, _, _, _| {
            Err(CliCommandError {
                message: "Command failed: /opt/homebrew/bin/gh pr create in /Users/alice/project with https://alice:secret-token@example.test/repo?access_token=also-secret".into(),
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                killed: false,
                aborted: false,
            })
        })),
        ..Default::default()
    });
    let res = service
        .create_pull_request(
            Path::new("/Users/alice/project"),
            &GitHubPullRequestCreateInput { title: "T".into(), ..Default::default() },
            None,
        )
        .expect("ok");
    match res {
        GitHubPullRequestCreateResult::Unknown { message } => {
            assert!(!message.contains("secret-token"), "{message}");
            assert!(!message.contains("/Users/alice/project"), "{message}");
            assert!(!message.contains("/opt/homebrew/bin/gh"), "{message}");
        }
        other => panic!("expected Unknown, got {other:?}"),
    }
}

/// ts: CI status includes a failing check past the first GraphQL page
#[test]
fn ci_status_includes_a_failing_check_past_the_first_graphql_page() {
    let checks: Vec<FakeCheck> = (0..101)
        .map(|i| FakeCheck {
            name: format!("check-{i}"),
            status: "COMPLETED".into(),
            conclusion: Some(if i == 100 { "FAILURE" } else { "SUCCESS" }.into()),
        })
        .collect();
    let mut p44 = pr(44);
    p44.checks = checks;
    let (service, github, _, _) = setup(SetupOpts { prs: vec![p44], ..Default::default() });
    let status = service.get_pull_request(Path::new("/repo"), "acme/app", 44, None, false).expect("ok");
    assert_eq!(github.pull_request_checks_len("acme/app", 44), 101);
    assert_eq!(status.availability, ChatPullRequestAvailability::Ready);
    let found = status.pull_request.expect("pr");
    assert_eq!(found.checks.len(), 100);
    assert_eq!(found.checks_state, Some(ChatPullRequestChecksState::Failing));
}

/// ts: an interactive current read sees CI that changed inside the background cache window
#[test]
fn an_interactive_current_read_sees_ci_that_changed_inside_the_background_cache_window() {
    let clock = ManualClock::new(T0);
    let github = FakeGitHub::new("github.com", vec!["acme/app".into()], vec![pr(7)], Some(clock.clone()));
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
        clock: Some(clock),
        window_ms: Some(10),
        max_entries: None,
    });
    let service = GitHubPullRequestService::new(GitHubPullRequestServiceOptions {
        reader: Arc::new(reader),
        repositories: Arc::new(FixedRepo(LocalRepositoryResult::Ok(default_local()))),
        runner: None,
        resolve_binary: Some(Arc::new(|| "gh".into())),
        create_timeout_ms: None,
        max_buffer_bytes: None,
    });

    let first = service.current_pull_request(Path::new("/repo"), None, false).expect("ok");
    github.update_pull_request("acme/app", 7, |p| {
        p.checks =
            vec![FakeCheck { name: "test".into(), status: "COMPLETED".into(), conclusion: Some("FAILURE".into()) }];
    });
    let cached = service.current_pull_request(Path::new("/repo"), None, false).expect("ok");
    let refreshed = service.current_pull_request(Path::new("/repo"), None, true).expect("ok");

    assert_eq!(first.pull_request.and_then(|p| p.checks_state), Some(ChatPullRequestChecksState::Passing));
    assert_eq!(cached.pull_request.and_then(|p| p.checks_state), Some(ChatPullRequestChecksState::Passing));
    assert_eq!(refreshed.pull_request.and_then(|p| p.checks_state), Some(ChatPullRequestChecksState::Failing));
    assert_eq!(transport.requests().len(), 2);
}

/// ts: aborted reads reject instead of becoming GitHub errors
#[test]
fn aborted_reads_reject_instead_of_becoming_github_errors() {
    let (service, _, _, _) = setup(SetupOpts { prs: vec![pr(7)], ..Default::default() });
    let cancel = CancelToken::new();
    cancel.abort();
    assert_eq!(service.current_pull_request(Path::new("/repo"), Some(cancel), false), Err(GitHubApiError::Aborted));
}

/// ts: GitHub CLI environment removes Git routing while preserving noninteractive auth lookup
#[test]
fn github_cli_environment_removes_git_routing_while_preserving_noninteractive_auth_lookup() {
    let env = github_cli_environment(&env_map(&[
        ("GIT_DIR", "/tmp/wrong.git"),
        ("GH_HOST", "github.example.test"),
        ("GH_TOKEN", "kept-for-gh"),
    ]));
    assert!(!env.contains_key("GIT_DIR"));
    assert!(!env.contains_key("GH_HOST"));
    assert_eq!(env.get("GIT_TERMINAL_PROMPT").map(String::as_str), Some("0"));
    assert_eq!(env.get("GH_TOKEN").map(String::as_str), Some("kept-for-gh"));
}
