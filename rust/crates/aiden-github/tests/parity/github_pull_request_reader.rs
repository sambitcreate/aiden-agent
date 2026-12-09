//! port-of: main/services/github/github-pull-request-reader.test.ts

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread;

use aiden_github::api::{CancelToken, GitHubApi, GitHubApiError, GitHubApiOptions, HttpResponse};
use aiden_github::fake_server::{FakeCheck, FakeGitHub, FakePullRequest};
use aiden_github::pr_graphql::{
    PullRequestEntryReader, PullRequestEntryResult, PullRequestQueryEntry, PullRequestReadOptions,
};
use aiden_github::pr_reader::{BatchedPullRequestReader, BatchedPullRequestReaderOptions};
use aiden_github::request_gate::GitHubRateLimitGate;
use serde_json::json;
use url::Url;

use crate::support::{ManualClock, RecordingTransport, fixed_creds};

const T0: i64 = 1_791_374_400_000;

fn fake_pr(number: u64, checks: Option<Vec<FakeCheck>>, repo: Option<&str>) -> FakePullRequest {
    FakePullRequest {
        repository: repo.unwrap_or("acme/app").into(),
        number,
        title: format!("Change {number}"),
        state: "OPEN".into(),
        is_draft: false,
        head_ref_name: format!("topic/{number}"),
        base_ref_name: "main".into(),
        head_ref_oid: "a".repeat(40),
        head_owner: "acme".into(),
        checks: checks.unwrap_or_else(|| {
            vec![FakeCheck { name: "test".into(), status: "COMPLETED".into(), conclusion: Some("SUCCESS".into()) }]
        }),
        created_at: T0,
        updated_at: T0,
    }
}

fn setup(
    prs: Vec<FakePullRequest>,
) -> (Arc<BatchedPullRequestReader>, Arc<FakeGitHub>, Arc<RecordingTransport>, Arc<ManualClock>) {
    let clock = ManualClock::new(T0);
    let github = FakeGitHub::new("github.com", vec!["acme/app".into(), "acme/other".into()], prs, Some(clock.clone()));
    let enterprise = FakeGitHub::new(
        "ghe.example",
        vec!["corp/app".into()],
        vec![fake_pr(9, None, Some("corp/app"))],
        Some(clock.clone()),
    );
    let gh_cb = Arc::clone(&github);
    let ent_cb = Arc::clone(&enterprise);
    let transport = RecordingTransport::new(move |_, req| {
        if req.url.starts_with("https://ghe.example/") { Ok(ent_cb.answer(req)) } else { Ok(gh_cb.answer(req)) }
    });
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "token-a"), ("ghe.example", "token-b")]),
        gate: Some(Arc::new(GitHubRateLimitGate::new(Some(clock.clone()), None))),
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
        window_ms: Some(30),
        max_entries: None,
    });
    (reader, github, transport, clock)
}

fn num_entry(n: u64) -> PullRequestQueryEntry {
    PullRequestQueryEntry::Number { owner: "acme".into(), name: "app".into(), number: n }
}

fn bg() -> PullRequestReadOptions {
    PullRequestReadOptions { operation: "test".into(), ..Default::default() }
}

/// ts: reads issued together travel in one request per host
#[test]
fn reads_issued_together_travel_in_one_request_per_host() {
    let (reader, _, transport, _) = setup(vec![fake_pr(1, None, None), fake_pr(2, None, None), fake_pr(3, None, None)]);
    let handles = vec![
        {
            let r = Arc::clone(&reader);
            thread::spawn(move || r.read("github.com", num_entry(1), bg()).expect("ok"))
        },
        {
            let r = Arc::clone(&reader);
            thread::spawn(move || r.read("github.com", num_entry(2), bg()).expect("ok"))
        },
        {
            let r = Arc::clone(&reader);
            thread::spawn(move || {
                r.read(
                    "github.com",
                    PullRequestQueryEntry::Repository { owner: "acme".into(), name: "other".into() },
                    bg(),
                )
                .expect("ok")
            })
        },
        {
            let r = Arc::clone(&reader);
            thread::spawn(move || {
                r.read(
                    "ghe.example",
                    PullRequestQueryEntry::Number { owner: "corp".into(), name: "app".into(), number: 9 },
                    bg(),
                )
                .expect("ok")
            })
        },
    ];
    let results: Vec<PullRequestEntryResult> = handles.into_iter().map(|h| h.join().expect("join")).collect();
    let summaries: Vec<String> = results
        .iter()
        .map(|r| match r {
            PullRequestEntryResult::Ok { repository, pull_requests } => pull_requests
                .first()
                .map(|p| p.summary.number.to_string())
                .unwrap_or_else(|| repository.name_with_owner.clone()),
            other => other.kind_str().to_owned(),
        })
        .collect();
    assert_eq!(summaries, vec!["1", "2", "acme/other", "9"]);
    let mut hosts: Vec<String> = transport
        .requests()
        .iter()
        .map(|r| Url::parse(&r.url).expect("url").host_str().unwrap_or("").to_owned())
        .collect();
    hosts.sort();
    assert_eq!(hosts, vec!["api.github.com", "ghe.example"]);
}

/// ts: identical reads in flight are asked once
#[test]
fn identical_reads_in_flight_are_asked_once() {
    let (reader, _, transport, _) = setup(vec![fake_pr(1, None, None)]);
    let r1 = Arc::clone(&reader);
    let r2 = Arc::clone(&reader);
    let h1 = thread::spawn(move || r1.read("github.com", num_entry(1), bg()).expect("ok"));
    let h2 = thread::spawn(move || r2.read("github.com", num_entry(1), bg()).expect("ok"));
    assert_eq!(h1.join().expect("j1").kind_str(), "ok");
    assert_eq!(h2.join().expect("j2").kind_str(), "ok");
    let reqs = transport.requests();
    assert_eq!(reqs.len(), 1);
    let mut keys: Vec<String> = reqs[0]
        .json
        .as_ref()
        .and_then(|j| j["variables"].as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    assert_eq!(keys, vec!["n0", "o0", "p0"]);
}

/// ts: reads that differ only in version share one question and each get its answer
#[test]
fn reads_that_differ_only_in_version_share_one_question_and_each_get_its_answer() {
    let (reader, _, transport, _) = setup(vec![fake_pr(1, None, None), fake_pr(2, None, None)]);
    let h1 = {
        let r = Arc::clone(&reader);
        thread::spawn(move || {
            r.read("github.com", num_entry(1), PullRequestReadOptions { version: Some("sha-1".into()), ..bg() })
                .expect("ok")
        })
    };
    let h2 = {
        let r = Arc::clone(&reader);
        thread::spawn(move || r.read("github.com", num_entry(2), bg()).expect("ok"))
    };
    let h3 = {
        let r = Arc::clone(&reader);
        thread::spawn(move || {
            r.read("github.com", num_entry(1), PullRequestReadOptions { version: Some("sha-2".into()), ..bg() })
                .expect("ok")
        })
    };
    let nums: Vec<Option<u64>> = [h1, h2, h3]
        .into_iter()
        .map(|h| match h.join().expect("join") {
            PullRequestEntryResult::Ok { pull_requests, .. } => pull_requests.first().map(|p| p.summary.number),
            _ => None,
        })
        .collect();
    assert_eq!(nums, vec![Some(1), Some(2), Some(1)]);
    let reqs = transport.requests();
    assert_eq!(reqs.len(), 1);
    let mut keys: Vec<String> = reqs[0]
        .json
        .as_ref()
        .and_then(|j| j["variables"].as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    assert_eq!(keys, vec!["n0", "n1", "o0", "o1", "p0", "p1"]);
}

/// ts: answers are reused until they may have changed; interactive and new versions read again
#[test]
fn answers_are_reused_until_they_may_have_changed_interactive_and_new_versions_read_again() {
    let (reader, _, transport, clock) = setup(vec![fake_pr(1, None, None)]);
    reader.read("github.com", num_entry(1), bg()).expect("ok");
    clock.advance(30_000);
    reader.read("github.com", num_entry(1), bg()).expect("ok");
    assert_eq!(transport.requests().len(), 1);

    reader.read("github.com", num_entry(1), PullRequestReadOptions { interactive: true, ..bg() }).expect("ok");
    assert_eq!(transport.requests().len(), 2);

    clock.advance(61_000);
    reader.read("github.com", num_entry(1), bg()).expect("ok");
    assert_eq!(transport.requests().len(), 3);

    let head = PullRequestQueryEntry::Head { owner: "acme".into(), name: "app".into(), head_branch: "topic/1".into() };
    reader
        .read("github.com", head.clone(), PullRequestReadOptions { version: Some("sha-1".into()), ..bg() })
        .expect("ok");
    reader
        .read("github.com", head.clone(), PullRequestReadOptions { version: Some("sha-1".into()), ..bg() })
        .expect("ok");
    reader.read("github.com", head, PullRequestReadOptions { version: Some("sha-2".into()), ..bg() }).expect("ok");
    assert_eq!(transport.requests().len(), 5);
}

/// ts: running checks shorten how long an answer is reused
#[test]
fn running_checks_shorten_how_long_an_answer_is_reused() {
    let (reader, _, transport, clock) = setup(vec![fake_pr(
        1,
        Some(vec![FakeCheck { name: "test".into(), status: "IN_PROGRESS".into(), conclusion: None }]),
        None,
    )]);
    reader.read("github.com", num_entry(1), bg()).expect("ok");
    clock.advance(20_000);
    reader.read("github.com", num_entry(1), bg()).expect("ok");
    assert_eq!(transport.requests().len(), 2);
}

/// ts: failures are never reused
#[test]
fn failures_are_never_reused() {
    let (reader, github, transport, _) = setup(vec![fake_pr(1, None, None)]);
    github.set_script(Some(Arc::new(|_, _| {
        Some(HttpResponse {
            status: 502,
            headers: BTreeMap::new(),
            body: json!({ "message": "Server Error" }).to_string(),
        })
    })));
    assert_eq!(reader.read("github.com", num_entry(1), bg()).expect("ok").kind_str(), "failed");
    github.set_script(None);
    assert_eq!(reader.read("github.com", num_entry(1), bg()).expect("ok").kind_str(), "ok");
    assert_eq!(transport.requests().len(), 2);
}

/// ts: a rate limit answers every read in the request with the retry time
#[test]
fn a_rate_limit_answers_every_read_in_the_request_with_the_retry_time() {
    let (reader, github, _, _) = setup(vec![fake_pr(1, None, None), fake_pr(2, None, None)]);
    github.set_script(Some(Arc::new(|_, _| {
        let mut h = BTreeMap::new();
        h.insert("retry-after".into(), "120".into());
        Some(HttpResponse {
            status: 403,
            headers: h,
            body: json!({ "message": "You have exceeded a secondary rate limit." }).to_string(),
        })
    })));
    let r1 = Arc::clone(&reader);
    let r2 = Arc::clone(&reader);
    let h1 = thread::spawn(move || r1.read("github.com", num_entry(1), bg()).expect("ok"));
    let h2 = thread::spawn(move || r2.read("github.com", num_entry(2), bg()).expect("ok"));
    for res in [h1.join().expect("j1"), h2.join().expect("j2")] {
        assert!(matches!(res, PullRequestEntryResult::RateLimited { retry_at: Some(t), .. } if t == T0 + 120_000));
    }
}

/// ts: one missing repository or pull request does not fail its neighbours
#[test]
fn one_missing_repository_or_pull_request_does_not_fail_its_neighbours() {
    let (reader, _, transport, _) = setup(vec![fake_pr(1, None, None), fake_pr(2, None, None)]);
    let h1 = {
        let r = Arc::clone(&reader);
        thread::spawn(move || {
            r.read("github.com", PullRequestQueryEntry::Repository { owner: "acme".into(), name: "gone".into() }, bg())
                .expect("ok")
        })
    };
    let h2 = {
        let r = Arc::clone(&reader);
        thread::spawn(move || r.read("github.com", num_entry(404), bg()).expect("ok"))
    };
    let h3 = {
        let r = Arc::clone(&reader);
        thread::spawn(move || r.read("github.com", num_entry(2), bg()).expect("ok"))
    };
    assert_eq!(h1.join().expect("j1").kind_str(), "not-found");
    assert_eq!(h2.join().expect("j2").kind_str(), "not-found");
    match h3.join().expect("j3") {
        PullRequestEntryResult::Ok { pull_requests, .. } => assert_eq!(pull_requests[0].summary.number, 2),
        other => panic!("expected Ok, got {other:?}"),
    }
    assert_eq!(transport.requests().len(), 1);
}

/// ts: a document-level error retries each read on its own
#[test]
fn a_document_level_error_retries_each_read_on_its_own() {
    let (reader, github, transport, _) = setup(vec![fake_pr(1, None, None), fake_pr(2, None, None)]);
    github.set_script(Some(Arc::new(|_, parsed| {
        let count = parsed.and_then(|j| j["variables"].as_object()).map(serde_json::Map::len).unwrap_or(0);
        if count > 3 {
            Some(HttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: json!({ "data": null, "errors": [{ "message": "Something went wrong while executing your query." }] })
                    .to_string(),
            })
        } else {
            None
        }
    })));
    let r1 = Arc::clone(&reader);
    let r2 = Arc::clone(&reader);
    let h1 = thread::spawn(move || r1.read("github.com", num_entry(1), bg()).expect("ok"));
    let h2 = thread::spawn(move || r2.read("github.com", num_entry(2), bg()).expect("ok"));
    assert_eq!(h1.join().expect("j1").kind_str(), "ok");
    assert_eq!(h2.join().expect("j2").kind_str(), "ok");
    assert_eq!(transport.requests().len(), 3);
}

/// ts: more than 25 reads are split across documents
#[test]
fn more_than_25_reads_are_split_across_documents() {
    let many: Vec<FakePullRequest> = (1..=30).map(|i| fake_pr(i, None, None)).collect();
    let (reader, _, transport, _) = setup(many);
    let handles: Vec<_> = (1..=30)
        .map(|i| {
            let r = Arc::clone(&reader);
            thread::spawn(move || r.read("github.com", num_entry(i), bg()).expect("ok"))
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().expect("join").kind_str(), "ok");
    }
    assert_eq!(transport.requests().len(), 2);
}

/// ts: one caller abandoning a shared read leaves it running for the others
#[test]
fn one_caller_abandoning_a_shared_read_leaves_it_running_for_the_others() {
    let (reader, _, transport, _) = setup(vec![fake_pr(1, None, None)]);
    let cancel = CancelToken::new();
    let cancel_cb = cancel.clone();
    let r1 = Arc::clone(&reader);
    let r2 = Arc::clone(&reader);
    let h1 = thread::spawn(move || {
        r1.read("github.com", num_entry(1), PullRequestReadOptions { cancel: Some(cancel_cb), ..bg() })
    });
    let h2 = thread::spawn(move || r2.read("github.com", num_entry(1), bg()));
    cancel.abort();
    assert_eq!(h1.join().expect("j1"), Err(GitHubApiError::Aborted));
    assert_eq!(h2.join().expect("j2").expect("ok").kind_str(), "ok");
    assert_eq!(transport.requests().len(), 1);
}
