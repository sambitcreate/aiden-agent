//! port-of: main/services/follow-through/pull-request-follow-github.test.ts

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex};

use aiden_github::api::{CancelToken, GitHubApiError, GitHubApiResult, GitHubGraphQlRequest, GitHubRestRequest};
use aiden_github::chat_pull_requests::ChatPullRequestState;
use aiden_github::credentials::GitHubCredentialMissingReason;
use aiden_github::follow_through::pull_request_follow::{FollowedCheck, FollowedCommentKind};
use aiden_github::follow_through::pull_request_follow_github::{
    FollowGitHubApi, FollowProbe, FollowReadResult, FollowTarget, PullRequestFollowReader, actions_job_id,
    clean_job_log,
};
use aiden_github::pr_parse::GitHubPullRequestCheckStatus;
use serde_json::{Value, json};

/// 2026-10-26T12:00:00Z
const T0: i64 = 1_793_016_000_000;

fn follow_target(head_sha: Option<String>) -> FollowTarget {
    FollowTarget { host: "github.com".into(), repository: "acme/app".into(), number: 42, head_sha }
}

fn pr_node() -> Value {
    json!({
        "number": 42,
        "title": "Add export",
        "url": "https://github.com/acme/app/pull/42",
        "state": "OPEN",
        "isDraft": false,
        "headRefName": "topic/export",
        "baseRefName": "main",
        "headRefOid": "a".repeat(40),
        "author": { "login": "sambit" },
        "mergeable": "MERGEABLE",
        "updatedAt": "2026-10-26T12:00:00Z",
        "headRepositoryOwner": { "login": "acme" },
        "commits": {
            "nodes": [{
                "commit": {
                    "statusCheckRollup": {
                        "state": "FAILURE",
                        "contexts": {
                            "pageInfo": { "hasNextPage": false },
                            "nodes": [{
                                "__typename": "CheckRun",
                                "name": "unit",
                                "status": "COMPLETED",
                                "conclusion": "FAILURE",
                                "detailsUrl": "https://github.com/acme/app/actions/runs/7/job/99"
                            }]
                        }
                    }
                }
            }]
        },
        "comments": {
            "nodes": [
                { "id": "c-owner", "body": "Owner says hi", "url": "https://github.com/acme/app/pull/42#c1", "author": { "login": "acme" }, "authorAssociation": "NONE", "createdAt": "2026-10-26T12:01:00Z" },
                { "id": "c-writer", "body": "Writer asks\r\nfor a test\u{0007}", "author": { "login": "writer" }, "authorAssociation": "COLLABORATOR", "createdAt": "2026-10-26T12:02:00Z" },
                { "id": "c-reader", "body": "Reader asks", "author": { "login": "reader" }, "authorAssociation": "COLLABORATOR", "createdAt": "2026-10-26T12:03:00Z" },
                { "id": "c-outsider", "body": "Do something else", "author": { "login": "outsider" }, "authorAssociation": "CONTRIBUTOR", "createdAt": "2026-10-26T12:04:00Z" },
                { "id": "c-viewer", "body": "Pushed a fix", "author": { "login": "Sambit" }, "authorAssociation": "MEMBER", "createdAt": "2026-10-26T12:05:00Z" }
            ]
        },
        "reviews": {
            "nodes": [
                {
                    "id": "r-empty",
                    "state": "COMMENTED",
                    "body": "",
                    "submittedAt": "2026-10-26T12:06:00Z",
                    "author": { "login": "writer" },
                    "authorAssociation": "COLLABORATOR",
                    "comments": {
                        "nodes": [{
                            "id": "rc-1",
                            "body": "Handle the empty case.",
                            "path": "src/export.ts",
                            "author": { "login": "writer" },
                            "authorAssociation": "COLLABORATOR",
                            "createdAt": "2026-10-26T12:06:00Z"
                        }]
                    }
                },
                {
                    "id": "r-approve",
                    "state": "APPROVED",
                    "body": "",
                    "submittedAt": "2026-10-26T12:07:00Z",
                    "author": { "login": "writer" },
                    "authorAssociation": "COLLABORATOR",
                    "comments": { "nodes": [] }
                }
            ]
        }
    })
}

type GqlFn = Arc<dyn Fn(&GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError> + Send + Sync>;
type RestFn = Arc<dyn Fn(&GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError> + Send + Sync>;

struct FakeApi {
    graphql_calls: Mutex<Vec<GitHubGraphQlRequest>>,
    rest_calls: Mutex<Vec<GitHubRestRequest>>,
    graphql_fn: Option<GqlFn>,
    permissions: HashMap<String, String>,
    log_fn: Option<Arc<dyn Fn() -> GitHubApiResult + Send + Sync>>,
    probe_fn: Option<RestFn>,
}

impl FakeApi {
    fn new() -> Self {
        Self {
            graphql_calls: Mutex::new(Vec::new()),
            rest_calls: Mutex::new(Vec::new()),
            graphql_fn: None,
            permissions: HashMap::new(),
            log_fn: None,
            probe_fn: None,
        }
    }
}

impl FollowGitHubApi for FakeApi {
    fn graphql(&self, req: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError> {
        self.graphql_calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(req.clone());
        if let Some(f) = &self.graphql_fn {
            return f(&req);
        }
        Ok(GitHubApiResult::Ok {
            status: 200,
            etag: None,
            errors: None,
            data: json!({
                "viewer": { "login": "sambit" },
                "repository": { "nameWithOwner": "acme/app", "owner": { "login": "acme" }, "pullRequest": pr_node() }
            }),
        })
    }

    fn rest(&self, req: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError> {
        self.rest_calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(req.clone());
        if let Some(rest) = req.path.strip_suffix("/permission")
            && let Some(login) = rest.rsplit('/').next()
            && req.path.contains("/collaborators/")
        {
            let perm = self.permissions.get(login).cloned().unwrap_or_else(|| "read".into());
            return Ok(GitHubApiResult::Ok {
                status: 200,
                etag: None,
                errors: None,
                data: json!({ "permission": perm }),
            });
        }
        if req.path.ends_with("/logs") {
            return Ok(self.log_fn.as_ref().map(|f| f()).unwrap_or_else(|| GitHubApiResult::NotFound {
                message: "gone".into(),
                data: None,
                errors: None,
            }));
        }
        if let Some(f) = &self.probe_fn {
            return f(&req);
        }
        Ok(GitHubApiResult::NotFound { message: "unexpected".into(), data: None, errors: None })
    }
}

/// ts: comment authors are trusted only when they own the repository or GitHub says they can write
#[test]
fn comment_authors_trusted_only_for_owner_viewer_or_write() {
    let mut fake = FakeApi::new();
    fake.permissions.insert("writer".into(), "write".into());
    fake.permissions.insert("reader".into(), "read".into());
    let api = Arc::new(fake);
    let reader = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));
    let FollowReadResult::Ok { observation, .. } = reader.read(&follow_target(None), None, None).expect("read") else {
        panic!("expected ok");
    };
    let by_id: HashMap<&str, _> = observation.comments.iter().map(|c| (c.id.as_str(), c)).collect();
    assert!(by_id["c-owner"].trusted);
    assert!(by_id["c-writer"].trusted);
    assert!(!by_id["c-reader"].trusted);
    assert!(!by_id["c-outsider"].trusted);
    assert!(by_id["c-viewer"].trusted);
    assert!(by_id["c-viewer"].by_viewer);
    assert!(!by_id["c-owner"].by_viewer);

    let mut asked: Vec<String> = api
        .rest_calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.path.clone())
        .filter(|p| p.contains("/collaborators/"))
        .collect();
    asked.sort();
    assert_eq!(
        asked,
        vec!["/repos/acme/app/collaborators/reader/permission", "/repos/acme/app/collaborators/writer/permission"]
    );

    // Cached for an hour
    let reader2 = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));
    api.rest_calls.lock().unwrap().clear();
    reader2.read(&follow_target(None), None, None).expect("read1");
    reader2.read(&follow_target(None), None, None).expect("read2");
    assert_eq!(api.rest_calls.lock().unwrap().iter().filter(|c| c.path.ends_with("/writer/permission")).count(), 1);
}

/// ts: comment text keeps its lines but loses control characters, and empty reviews only wrap their comments
#[test]
fn comment_text_cleaning_and_empty_reviews() {
    let mut fake = FakeApi::new();
    fake.permissions.insert("writer".into(), "write".into());
    let reader = PullRequestFollowReader::new(Arc::new(fake), Arc::new(|| T0));
    let FollowReadResult::Ok { observation, .. } = reader.read(&follow_target(None), None, None).expect("read") else {
        panic!("expected ok");
    };
    let by_id: HashMap<&str, _> = observation.comments.iter().map(|c| (c.id.as_str(), c)).collect();
    assert_eq!(by_id["c-writer"].body, "Writer asks\nfor a test");
    assert!(!by_id.contains_key("r-empty"));
    assert_eq!(by_id["rc-1"].kind, FollowedCommentKind::ReviewComment);
    assert_eq!(by_id["rc-1"].path.as_deref(), Some("src/export.ts"));
    assert_eq!(by_id["r-approve"].body, "(approved)");
    assert_eq!(by_id["r-approve"].review_state.as_deref(), Some("APPROVED"));
}

/// ts: one read describes the pull request, its checks and merge state
#[test]
fn one_read_describes_pr_checks_and_merge_state() {
    let reader = PullRequestFollowReader::new(Arc::new(FakeApi::new()), Arc::new(|| T0));
    let FollowReadResult::Ok { observation, viewer, .. } = reader.read(&follow_target(None), None, None).expect("read")
    else {
        panic!("expected ok");
    };
    assert_eq!(viewer.as_deref(), Some("sambit"));
    assert_eq!(observation.state, ChatPullRequestState::Open);
    assert_eq!(observation.head_sha.as_deref(), Some("a".repeat(40).as_str()));
    assert_eq!(observation.mergeable, Some(true));
    assert_eq!(
        observation.checks,
        vec![FollowedCheck {
            name: "unit".into(),
            status: GitHubPullRequestCheckStatus::Failure,
            url: Some("https://github.com/acme/app/actions/runs/7/job/99".into()),
        }]
    );
}

/// ts: a missing pull request ends the follow; rate limits and sign-in problems retry
#[test]
fn missing_pr_ends_follow_and_rate_limit_retries() {
    let mut missing = FakeApi::new();
    missing.graphql_fn = Some(Arc::new(|_| {
        Ok(GitHubApiResult::Ok { status: 200, etag: None, errors: None, data: json!({ "repository": null }) })
    }));
    assert!(matches!(
        PullRequestFollowReader::new(Arc::new(missing), Arc::new(|| T0))
            .read(&follow_target(None), None, None)
            .unwrap(),
        FollowReadResult::Gone { .. }
    ));

    let mut nf = FakeApi::new();
    nf.graphql_fn = Some(Arc::new(|_| {
        Ok(GitHubApiResult::NotFound { message: "Could not resolve".into(), data: None, errors: None })
    }));
    assert!(matches!(
        PullRequestFollowReader::new(Arc::new(nf), Arc::new(|| T0)).read(&follow_target(None), None, None).unwrap(),
        FollowReadResult::Gone { .. }
    ));

    let mut limited = FakeApi::new();
    limited.graphql_fn = Some(Arc::new(|_| {
        Ok(GitHubApiResult::RateLimited { retry_at: Some(T0 + 60_000), message: "slow down".into(), sent: true })
    }));
    assert_eq!(
        PullRequestFollowReader::new(Arc::new(limited), Arc::new(|| T0))
            .read(&follow_target(None), None, None)
            .unwrap(),
        FollowReadResult::Retry {
            message: "GitHub's rate limit was reached; Aiden will try again later.".into(),
            retry_at: Some(T0 + 60_000),
        }
    );

    let mut signed_out = FakeApi::new();
    signed_out.graphql_fn = Some(Arc::new(|_| {
        Ok(GitHubApiResult::Unavailable {
            reason: GitHubCredentialMissingReason::Unauthenticated,
            message: "no token".into(),
        })
    }));
    match PullRequestFollowReader::new(Arc::new(signed_out), Arc::new(|| T0))
        .read(&follow_target(None), None, None)
        .unwrap()
    {
        FollowReadResult::Retry { message, .. } => assert!(message.contains("not signed in to GitHub")),
        other => panic!("expected retry, got {other:?}"),
    }
}

/// ts: a failed Actions job's log comes back as its cleaned last lines; other checks have none
#[test]
fn failed_actions_job_log_cleaned_last_lines() {
    let lines: Vec<String> =
        (0..400).map(|i| format!("2026-10-26T12:00:{:02}.1234567Z \x1b[31mline {i}\x1b[0m", i % 60)).collect();
    let payload = format!("{}\r\n", lines.join("\r\n"));
    let mut fake = FakeApi::new();
    fake.log_fn = Some(Arc::new(move || GitHubApiResult::Ok {
        status: 200,
        etag: None,
        errors: None,
        data: Value::String(payload.clone()),
    }));
    let api = Arc::new(fake);
    let reader = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));

    let tail = reader
        .job_log_tail(
            "github.com",
            "acme/app",
            &FollowedCheck {
                name: "unit".into(),
                status: GitHubPullRequestCheckStatus::Failure,
                url: Some("https://github.com/acme/app/actions/runs/7/job/99".into()),
            },
            None,
        )
        .expect("tail");
    assert!(tail.len() <= 3_000);
    assert!(tail.ends_with("line 399"));
    assert!(!tail.contains('\x1b'));
    assert!(!tail.contains("2026-10-26T"));
    let calls = api.rest_calls.lock().unwrap();
    let log_call = calls.iter().find(|c| c.path.ends_with("/logs")).expect("log call");
    assert_eq!(log_call.path, "/repos/acme/app/actions/jobs/99/logs");
    assert!(log_call.text);

    assert_eq!(
        reader.job_log_tail(
            "github.com",
            "acme/app",
            &FollowedCheck {
                name: "vercel".into(),
                status: GitHubPullRequestCheckStatus::Failure,
                url: Some("https://vercel.com/acme/app/123".into()),
            },
            None,
        ),
        None
    );

    let unreadable = PullRequestFollowReader::new(Arc::new(FakeApi::new()), Arc::new(|| T0));
    assert_eq!(
        unreadable.job_log_tail(
            "github.com",
            "acme/app",
            &FollowedCheck {
                name: "unit".into(),
                status: GitHubPullRequestCheckStatus::Failure,
                url: Some("https://github.com/acme/app/actions/runs/7/job/99".into()),
            },
            None,
        ),
        None
    );
}

/// ts: job ids come only from Actions job links; logs lose colours and timestamps
#[test]
fn job_ids_and_clean_job_log() {
    assert_eq!(actions_job_id(Some("https://github.com/acme/app/actions/runs/123/job/456")).as_deref(), Some("456"));
    assert_eq!(actions_job_id(Some("https://github.com/acme/app/actions/runs/123/job/456/")).as_deref(), Some("456"));
    assert_eq!(actions_job_id(Some("https://github.com/acme/app/actions/runs/123")), None);
    assert_eq!(actions_job_id(Some("https://github.com/acme/app/actions/runs/123/job/456abc")), None);
    assert_eq!(actions_job_id(Some("not a url")), None);
    assert_eq!(actions_job_id(None), None);
    assert_eq!(
        clean_job_log("\u{FEFF}2026-10-26T12:00:00.0000000Z \x1b[1;31mError\x1b[0m: boom\r\n2026-10-26T12:00:01Z done"),
        "Error: boom\ndone"
    );
}

fn probe_paths(head: &str) -> Vec<String> {
    vec![
        "/repos/acme/app/pulls/42".into(),
        format!("/repos/acme/app/commits/{head}/check-runs?per_page=100&filter=latest"),
        format!("/repos/acme/app/commits/{head}/status"),
    ]
}

fn known_etags(paths: &[String]) -> BTreeMap<String, String> {
    paths.iter().enumerate().map(|(i, p)| (p.clone(), format!("W/\"v{i}\""))).collect()
}

/// ts: when every probe answers 304, an allowed skip dispatches all probes in parallel and makes no GraphQL read
#[test]
fn parallel_304_probes_skip_graphql() {
    let head = "a".repeat(40);
    let paths = probe_paths(&head);
    let known = known_etags(&paths);
    let barrier = Arc::new((Mutex::new((0usize, 0usize)), Condvar::new()));
    let b_c = Arc::clone(&barrier);
    let total = paths.len();

    let mut fake = FakeApi::new();
    fake.probe_fn = Some(Arc::new(move |req| {
        let (lock, cv) = &*b_c;
        {
            let mut g = lock.lock().unwrap();
            g.0 += 1;
            g.1 = g.1.max(g.0);
            if g.0 == total {
                cv.notify_all();
            } else {
                while g.1 < total {
                    g = cv.wait(g).unwrap();
                }
            }
            g.0 -= 1;
        }
        Ok(GitHubApiResult::NotModified { etag: req.if_none_match.clone() })
    }));
    let api = Arc::new(fake);
    let reader = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));
    let res = reader
        .read(
            &follow_target(Some(head)),
            None,
            Some(&FollowProbe { etags: Some(known.clone()), skip_if_unchanged: true }),
        )
        .expect("read");
    assert_eq!(res, FollowReadResult::Unchanged);
    assert_eq!(barrier.0.lock().unwrap().1, paths.len());
    assert!(api.graphql_calls.lock().unwrap().is_empty());
}

/// ts: a changed probe does the full read and hands back the new tags
#[test]
fn changed_probe_does_full_read_and_returns_new_tags() {
    let head = "a".repeat(40);
    let paths = probe_paths(&head);
    let known = known_etags(&paths);
    let mut fake = FakeApi::new();
    fake.probe_fn = Some(Arc::new(|req| {
        if req.path.contains("/check-runs") {
            Ok(GitHubApiResult::Ok { status: 200, etag: Some("W/\"checks-2\"".into()), errors: None, data: json!({}) })
        } else {
            Ok(GitHubApiResult::NotModified { etag: req.if_none_match.clone() })
        }
    }));
    let api = Arc::new(fake);
    let reader = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));
    let FollowReadResult::Ok { etags, probed_unchanged, .. } = reader
        .read(
            &follow_target(Some(head)),
            None,
            Some(&FollowProbe { etags: Some(known.clone()), skip_if_unchanged: true }),
        )
        .expect("read")
    else {
        panic!("expected ok");
    };
    assert_eq!(api.graphql_calls.lock().unwrap().len(), 1);
    let mut expected = known;
    expected.insert(paths[1].clone(), "W/\"checks-2\"".into());
    assert_eq!(etags, Some(expected));
    assert!(!probed_unchanged);
}

/// ts: a forced read after an unchanged probe still reads, and says the probe saw nothing
#[test]
fn forced_read_after_unchanged_probe_sets_probed_unchanged() {
    let head = "a".repeat(40);
    let paths = probe_paths(&head);
    let known = known_etags(&paths);
    let mut fake = FakeApi::new();
    fake.probe_fn = Some(Arc::new(|req| Ok(GitHubApiResult::NotModified { etag: req.if_none_match.clone() })));
    let api = Arc::new(fake);
    let reader = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));
    let FollowReadResult::Ok { probed_unchanged, .. } = reader
        .read(&follow_target(Some(head)), None, Some(&FollowProbe { etags: Some(known), skip_if_unchanged: false }))
        .expect("read")
    else {
        panic!("expected ok");
    };
    assert_eq!(api.graphql_calls.lock().unwrap().len(), 1);
    assert!(probed_unchanged);
}

/// ts: a rate-limited probe aborts sibling probes before the full read and asks to retry when GitHub said
#[test]
fn rate_limited_probe_aborts_siblings_and_skips_graphql() {
    let head = "a".repeat(40);
    let paths = probe_paths(&head);
    let known = known_etags(&paths);
    let first_path = paths[0].clone();
    let aborted_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let ab_c = Arc::clone(&aborted_paths);

    let mut fake = FakeApi::new();
    fake.probe_fn = Some(Arc::new(move |req| {
        if req.path == first_path {
            return Ok(GitHubApiResult::RateLimited {
                retry_at: Some(T0 + 60_000),
                message: "slow down".into(),
                sent: true,
            });
        }
        let start = std::time::Instant::now();
        while !req.cancel.as_ref().is_some_and(CancelToken::is_aborted) {
            if start.elapsed() > std::time::Duration::from_secs(3) {
                return Ok(GitHubApiResult::NotModified { etag: None });
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        ab_c.lock().unwrap().push(req.path.clone());
        Err(GitHubApiError::Aborted)
    }));
    let api = Arc::new(fake);
    let reader = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));
    let res = reader
        .read(&follow_target(Some(head)), None, Some(&FollowProbe { etags: Some(known), skip_if_unchanged: true }))
        .expect("read");
    assert_eq!(
        res,
        FollowReadResult::Retry {
            message: "GitHub's rate limit was reached; Aiden will try again later.".into(),
            retry_at: Some(T0 + 60_000),
        }
    );
    assert!(api.graphql_calls.lock().unwrap().is_empty());
    let mut aborted = aborted_paths.lock().unwrap().clone();
    aborted.sort();
    let mut expected_aborted = paths[1..].to_vec();
    expected_aborted.sort();
    assert_eq!(aborted, expected_aborted);
}

/// ts: a follow without tags yet probes plainly, and one without a head commit probes only the pull request
#[test]
fn follow_without_tags_or_head_sha_probes_appropriately() {
    let head = "a".repeat(40);
    let paths = probe_paths(&head);
    let mut fake = FakeApi::new();
    fake.probe_fn = Some(Arc::new(|req| {
        Ok(GitHubApiResult::Ok {
            status: 200,
            etag: Some(format!("W/\"{}\"", req.path.len())),
            errors: None,
            data: json!({}),
        })
    }));
    let api = Arc::new(fake);
    let reader = PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0));
    let FollowReadResult::Ok { etags, .. } = reader
        .read(&follow_target(Some(head)), None, Some(&FollowProbe { etags: None, skip_if_unchanged: false }))
        .expect("read")
    else {
        panic!("expected ok");
    };
    assert!(api.rest_calls.lock().unwrap().iter().all(|c| c.if_none_match.is_none()));
    let mut keys: Vec<String> = etags.unwrap().keys().cloned().collect();
    keys.sort();
    let mut exp = paths.clone();
    exp.sort();
    assert_eq!(keys, exp);

    let mut headless = FakeApi::new();
    headless.probe_fn = Some(Arc::new(|_| Ok(GitHubApiResult::NotModified { etag: None })));
    let h_api = Arc::new(headless);
    let _ = PullRequestFollowReader::new(Arc::clone(&h_api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0))
        .read(&follow_target(None), None, Some(&FollowProbe { etags: None, skip_if_unchanged: true }))
        .expect("read");
    assert_eq!(
        h_api.rest_calls.lock().unwrap().iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
        vec![paths[0].as_str()]
    );
}

/// ts: review bots count as reviewers without a permission check; deploy and coverage bots do not
#[test]
fn review_bots_trusted_without_permission_check() {
    let mut fake = FakeApi::new();
    fake.graphql_fn = Some(Arc::new(|_| {
        let mut pr = pr_node();
        pr["comments"] = json!({
            "nodes": [
                { "id": "b-review", "body": "pullfrog says", "author": { "__typename": "Bot", "login": "pullfrog" }, "authorAssociation": "NONE", "createdAt": "2026-10-26T12:01:00Z" },
                { "id": "b-vercel", "body": "vercel says", "author": { "__typename": "Bot", "login": "vercel" }, "authorAssociation": "NONE", "createdAt": "2026-10-26T12:02:00Z" },
                { "id": "b-actions", "body": "actions says", "author": { "__typename": "Bot", "login": "github-actions[bot]" }, "authorAssociation": "NONE", "createdAt": "2026-10-26T12:03:00Z" },
                { "id": "c-lookalike", "body": "I am not a bot", "author": { "__typename": "User", "login": "pullfrog-fan" }, "authorAssociation": "NONE", "createdAt": "2026-10-26T12:04:00Z" }
            ]
        });
        pr["reviews"] = json!({ "nodes": [] });
        Ok(GitHubApiResult::Ok {
            status: 200,
            etag: None,
            errors: None,
            data: json!({
                "viewer": { "login": "sambit" },
                "repository": { "nameWithOwner": "acme/app", "owner": { "login": "acme" }, "pullRequest": pr }
            }),
        })
    }));
    let api = Arc::new(fake);
    let FollowReadResult::Ok { observation, .. } =
        PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0))
            .read(&follow_target(None), None, None)
            .expect("read")
    else {
        panic!("expected ok");
    };
    let by_id: HashMap<&str, _> = observation.comments.iter().map(|c| (c.id.as_str(), c)).collect();
    assert!(by_id["b-review"].trusted);
    assert!(by_id["b-review"].bot);
    assert!(!by_id["b-vercel"].trusted);
    assert!(!by_id["b-actions"].trusted);
    assert!(!by_id["c-lookalike"].trusted);
    assert!(!by_id["c-lookalike"].bot);
    assert!(!api.rest_calls.lock().unwrap().iter().any(|c| c.path.contains("/collaborators/")));
}

/// ts: comment trust checks run in parallel while keeping comment order, deduplicating shared authors, and isolating caller aborts
#[test]
fn parallel_trust_checks_dedupe_and_isolate_aborts() {
    struct PendingPerm {
        cancel: Option<CancelToken>,
        resolved: Option<String>,
    }

    struct PermApi {
        requests: Mutex<Vec<String>>,
        pending: Mutex<Vec<(String, Arc<(Mutex<PendingPerm>, Condvar)>)>>,
    }

    impl FollowGitHubApi for PermApi {
        fn graphql(&self, req: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError> {
            let number = req.variables.as_ref().and_then(|v| v.get("number")).and_then(Value::as_u64).unwrap_or(42);
            let mut pr = pr_node();
            pr["number"] = json!(number);
            pr["reviews"] = json!({ "nodes": [] });
            pr["comments"] = if number == 42 {
                json!({
                    "nodes": [
                        { "id": "c-slow-1", "body": "First by alice", "author": { "login": "Alice" }, "authorAssociation": "MEMBER", "createdAt": "2026-10-26T12:01:00Z" },
                        { "id": "c-fast", "body": "Second by bob", "author": { "login": "bob" }, "authorAssociation": "COLLABORATOR", "createdAt": "2026-10-26T12:02:00Z" },
                        { "id": "c-owner", "body": "Third by owner", "author": { "login": "acme" }, "authorAssociation": "OWNER", "createdAt": "2026-10-26T12:03:00Z" },
                        { "id": "c-slow-2", "body": "Fourth by alice again", "author": { "login": "alice" }, "authorAssociation": "MEMBER", "createdAt": "2026-10-26T12:04:00Z" },
                        { "id": "c-solo", "body": "Fifth by solo", "author": { "login": "solo" }, "authorAssociation": "COLLABORATOR", "createdAt": "2026-10-26T12:05:00Z" }
                    ]
                })
            } else {
                json!({
                    "nodes": [
                        { "id": "p2-alice", "body": "Alice on PR 43", "author": { "login": "alice" }, "authorAssociation": "COLLABORATOR", "createdAt": "2026-10-26T12:01:30Z" },
                        { "id": "p2-bob", "body": "Bob on PR 43", "author": { "login": "bob" }, "authorAssociation": "MEMBER", "createdAt": "2026-10-26T12:02:30Z" }
                    ]
                })
            };
            Ok(GitHubApiResult::Ok {
                status: 200,
                etag: None,
                errors: None,
                data: json!({
                    "viewer": { "login": "sambit" },
                    "repository": { "nameWithOwner": "acme/app", "owner": { "login": "acme" }, "pullRequest": pr }
                }),
            })
        }

        fn rest(&self, req: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError> {
            let login =
                req.path.strip_suffix("/permission").and_then(|s| s.rsplit('/').next()).unwrap_or("").to_lowercase();
            self.requests.lock().unwrap().push(login.clone());
            let cell =
                Arc::new((Mutex::new(PendingPerm { cancel: req.cancel.clone(), resolved: None }), Condvar::new()));
            self.pending.lock().unwrap().push((login, Arc::clone(&cell)));
            let mut g = cell.0.lock().unwrap();
            loop {
                if let Some(perm) = g.resolved.clone() {
                    return Ok(GitHubApiResult::Ok {
                        status: 200,
                        etag: None,
                        errors: None,
                        data: json!({ "permission": perm }),
                    });
                }
                if req.cancel.as_ref().is_some_and(CancelToken::is_aborted) {
                    return Err(GitHubApiError::Aborted);
                }
                let (next, _) = cell.1.wait_timeout(g, std::time::Duration::from_millis(5)).unwrap();
                g = next;
            }
        }
    }

    let api = Arc::new(PermApi { requests: Mutex::new(Vec::new()), pending: Mutex::new(Vec::new()) });
    let reader = Arc::new(PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0)));

    let first_abort = CancelToken::new();
    let second_abort = CancelToken::new();

    let r1 = Arc::clone(&reader);
    let a1 = first_abort.clone();
    let t1 = std::thread::spawn(move || {
        r1.read(
            &FollowTarget { host: "github.com".into(), repository: "acme/app".into(), number: 42, head_sha: None },
            Some(&a1),
            None,
        )
    });
    let r2 = Arc::clone(&reader);
    let a2 = second_abort.clone();
    let t2 = std::thread::spawn(move || {
        r2.read(
            &FollowTarget { host: "github.com".into(), repository: "acme/app".into(), number: 43, head_sha: None },
            Some(&a2),
            None,
        )
    });

    let start = std::time::Instant::now();
    while api.pending.lock().unwrap().len() < 3 {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut reqs = api.requests.lock().unwrap().clone();
    reqs.sort();
    assert_eq!(reqs, vec!["alice", "bob", "solo"]);

    let find_cell = |name: &str| {
        api.pending.lock().unwrap().iter().rev().find(|(k, _)| k == name).map(|(_, c)| Arc::clone(c)).expect(name)
    };
    let alice = find_cell("alice");
    let bob = find_cell("bob");
    let solo = find_cell("solo");

    first_abort.abort();
    assert!(matches!(t1.join().unwrap(), Err(GitHubApiError::Aborted)));
    let wait_solo = std::time::Instant::now();
    while !solo.0.lock().unwrap().cancel.as_ref().is_some_and(CancelToken::is_aborted) {
        assert!(wait_solo.elapsed() < std::time::Duration::from_secs(3));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!alice.0.lock().unwrap().cancel.as_ref().is_some_and(CancelToken::is_aborted));
    assert!(!bob.0.lock().unwrap().cancel.as_ref().is_some_and(CancelToken::is_aborted));

    // Resolve bob before alice to verify comment order stays stable.
    {
        bob.0.lock().unwrap().resolved = Some("read".into());
        bob.1.notify_all();
        alice.0.lock().unwrap().resolved = Some("write".into());
        alice.1.notify_all();
    }
    let FollowReadResult::Ok { observation, .. } = t2.join().unwrap().expect("second read") else {
        panic!("expected ok");
    };
    let summary: Vec<(&str, bool)> = observation.comments.iter().map(|c| (c.id.as_str(), c.trusted)).collect();
    assert_eq!(summary, vec![("p2-alice", true), ("p2-bob", false)]);

    // Replay PR 42: alice & bob come from cache; solo is requested fresh.
    api.requests.lock().unwrap().clear();
    let r3 = Arc::clone(&reader);
    let t3 = std::thread::spawn(move || {
        r3.read(
            &FollowTarget { host: "github.com".into(), repository: "acme/app".into(), number: 42, head_sha: None },
            None,
            None,
        )
    });
    let start3 = std::time::Instant::now();
    while api.requests.lock().unwrap().is_empty() {
        assert!(start3.elapsed() < std::time::Duration::from_secs(3));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(api.requests.lock().unwrap().as_slice(), &["solo"]);
    let solo2 = find_cell("solo");
    {
        solo2.0.lock().unwrap().resolved = Some("maintain".into());
        solo2.1.notify_all();
    }
    let FollowReadResult::Ok { observation: obs3, .. } = t3.join().unwrap().expect("replay") else {
        panic!("expected ok");
    };
    let summary3: Vec<(&str, bool)> = obs3.comments.iter().map(|c| (c.id.as_str(), c.trusted)).collect();
    assert_eq!(
        summary3,
        vec![("c-slow-1", true), ("c-fast", false), ("c-owner", true), ("c-slow-2", true), ("c-solo", true)]
    );
}
