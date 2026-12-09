//! port-of: main/services/github/github-request-gate.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;

use aiden_core::Clock;
use aiden_github::api::{
    CancelToken, GitHubApi, GitHubApiError, GitHubApiOptions, GitHubApiResult, GitHubGraphQlRequest, GitHubRestRequest,
    HttpRequest, HttpResponse, TransportError,
};
use aiden_github::graphql_budget::with_rate_limit_selection;
use aiden_github::request_gate::GitHubRateLimitGate;
use aiden_github::usage_ledger::GitHubUsageTotals;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::support::{ManualClock, RecordedRequest, RecordingTransport, fixed_creds, json_response};

// 2026-10-07T12:00:00Z
const T0: i64 = 1_791_374_400_000;

fn iso_utc(ms: i64) -> String {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).expect("ts").format(&Rfc3339).expect("fmt")
}

fn rate_limit_body(remaining: i64, limit: i64, cost: i64, reset_at: i64) -> Value {
    json!({
        "data": {
            "viewer": { "login": "octo" },
            "rateLimit": { "cost": cost, "limit": limit, "remaining": remaining, "resetAt": iso_utc(reset_at) }
        }
    })
}

fn harness(
    responder: impl Fn(&RecordedRequest, &HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync + 'static,
) -> (Arc<GitHubApi>, Arc<GitHubRateLimitGate>, Arc<ManualClock>, Arc<Mutex<Vec<String>>>, Arc<RecordingTransport>) {
    let clock = ManualClock::new(T0);
    let logs = Arc::new(Mutex::new(Vec::new()));
    let logs_cb = Arc::clone(&logs);
    let gate = Arc::new(GitHubRateLimitGate::new(
        Some(clock.clone()),
        Some(Arc::new(move |line| logs_cb.lock().expect("lock").push(line.to_owned()))),
    ));
    let transport = RecordingTransport::new(responder);
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "token-a"), ("ghe.example.com", "token-b")]),
        gate: Some(gate.clone()),
        transport: Some(transport.clone()),
        clock: Some(clock.clone()),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    (api, gate, clock, logs, transport)
}

fn read_gql(operation: &str, interactive: bool) -> GitHubGraphQlRequest {
    let mut r = GitHubGraphQlRequest::new("github.com", operation, "query Viewer { viewer { login } }");
    r.interactive = interactive;
    r
}

/// ts: sends nothing in the background until GitHub's retry time after a secondary limit
#[test]
fn sends_nothing_in_the_background_until_github_retry_time_after_a_secondary_limit() {
    let limited = Arc::new(AtomicBool::new(true));
    let limited_cb = Arc::clone(&limited);
    let (api, _, clock, _, transport) = harness(move |_, _| {
        if limited_cb.load(Ordering::SeqCst) {
            json_response(
                json!({ "message": "You have exceeded a secondary rate limit." }),
                403,
                &[("retry-after", "90")],
            )
        } else {
            json_response(json!({ "id": 1 }), 200, &[])
        }
    });

    let first = api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    assert!(matches!(first, GitHubApiResult::RateLimited { retry_at: Some(t), .. } if t == T0 + 90_000));

    clock.advance(60_000);
    let refused = api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    assert!(matches!(refused, GitHubApiResult::RateLimited { retry_at: Some(t), sent: false, .. } if t == T0 + 90_000));
    assert_eq!(transport.requests().len(), 1, "a paused scope must not reach GitHub");

    limited.store(false, Ordering::SeqCst);
    clock.advance(30_001);
    let resumed = api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    assert_eq!(resumed.kind_str(), "ok");
    assert_eq!(transport.requests().len(), 2);
}

/// ts: backs off from one minute and doubles when GitHub names no retry time
#[test]
fn backs_off_from_one_minute_and_doubles_when_github_names_no_retry_time() {
    let (api, gate, clock, _, _) =
        harness(|_, _| json_response(json!({ "message": "API rate limit exceeded" }), 429, &[]));
    api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    assert_eq!(gate.governor.paused_until("github.com:token-a"), Some(T0 + 60_000));

    clock.advance(60_001);
    api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    assert_eq!(gate.governor.paused_until("github.com:token-a"), Some(clock.now_ms() + 120_000));
}

/// ts: holds interactive requests until retryAt as well
#[test]
fn holds_interactive_requests_until_retry_at_as_well() {
    let limited = Arc::new(AtomicBool::new(true));
    let limited_cb = Arc::clone(&limited);
    let (api, _, clock, _, transport) = harness(move |_, _| {
        if limited_cb.load(Ordering::SeqCst) {
            json_response(json!({ "message": "API rate limit exceeded" }), 429, &[])
        } else {
            json_response(json!({ "id": 1 }), 200, &[])
        }
    });
    api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    limited.store(false, Ordering::SeqCst);
    clock.advance(10_000);

    let mut req = GitHubRestRequest::get("github.com", "repo", "/repos/acme/app");
    req.interactive = true;
    let clicked = api.rest(req.clone()).expect("ok");
    assert!(matches!(clicked, GitHubApiResult::RateLimited { sent: false, .. }));
    assert_eq!(transport.requests().len(), 1);

    clock.advance(50_001);
    let later = api.rest(req).expect("ok");
    assert_eq!(later.kind_str(), "ok");
    assert_eq!(transport.requests().len(), 2);
}

/// ts: does not clear a newer pause when an older request succeeds late
#[test]
fn does_not_clear_a_newer_pause_when_an_older_request_succeeds_late() {
    let call = Arc::new(AtomicUsize::new(0));
    let slow_entered = Arc::new(Barrier::new(2));
    let release_slow = Arc::new(Barrier::new(2));
    let call_cb = Arc::clone(&call);
    let slow_entered_cb = Arc::clone(&slow_entered);
    let release_slow_cb = Arc::clone(&release_slow);
    let (api, gate, _, _, _) = harness(move |_, _| {
        let n = call_cb.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            slow_entered_cb.wait();
            release_slow_cb.wait();
            json_response(json!({ "id": 1 }), 200, &[])
        } else {
            json_response(json!({ "message": "rate limit" }), 429, &[])
        }
    });
    let api_slow = Arc::clone(&api);
    let slow = thread::spawn(move || api_slow.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")));
    slow_entered.wait();
    let _limited = api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    release_slow.wait();
    let _ = slow.join().expect("join").expect("ok");
    assert_eq!(gate.governor.paused_until("github.com:token-a"), Some(T0 + 60_000));
}

/// ts: pauses each host and credential independently
#[test]
fn pauses_each_host_and_credential_independently() {
    let (api, _, _, _, transport) = harness(|req, _| {
        if req.url.starts_with("https://api.github.com") {
            json_response(json!({ "message": "rate limit" }), 429, &[])
        } else {
            json_response(json!({ "id": 1 }), 200, &[])
        }
    });
    api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    let enterprise = api.rest(GitHubRestRequest::get("ghe.example.com", "repo", "/repos/acme/app")).expect("ok");
    assert_eq!(enterprise.kind_str(), "ok");
    assert_eq!(transport.requests().len(), 2);
}

/// ts: asks GitHub for the point budget inside read queries but not mutations
#[test]
fn asks_github_for_the_point_budget_inside_read_queries_but_not_mutations() {
    let (api, _, _, _, transport) =
        harness(|_, _| json_response(rate_limit_body(4_000, 5_000, 1, T0 + 3_600_000), 200, &[]));
    api.graphql(read_gql("viewer", false)).expect("ok");
    api.graphql(GitHubGraphQlRequest::new(
        "github.com",
        "mutate",
        "mutation M { addStar(input: {}) { clientMutationId } }",
    ))
    .expect("ok");
    let reqs = transport.requests();
    let q0 = reqs[0].json.as_ref().and_then(|j| j["query"].as_str()).unwrap_or("");
    let q1 = reqs[1].json.as_ref().and_then(|j| j["query"].as_str()).unwrap_or("");
    assert!(q0.contains("rateLimit { cost limit remaining resetAt }"), "{q0}");
    assert!(!q1.contains("rateLimit"), "{q1}");
}

/// ts: keeps the last 10% of the GraphQL budget for interactive reads
#[test]
fn keeps_the_last_10_percent_of_the_graphql_budget_for_interactive_reads() {
    let (api, _, _, _, transport) =
        harness(|_, _| json_response(rate_limit_body(500, 5_000, 1, T0 + 3_600_000), 200, &[]));
    api.graphql(read_gql("viewer", false)).expect("ok");

    let bg = api.graphql(read_gql("viewer", false)).expect("ok");
    assert!(matches!(bg, GitHubApiResult::RateLimited { retry_at: Some(t), sent: false, .. } if t == T0 + 3_600_000));
    assert_eq!(transport.requests().len(), 1);

    let interactive = api.graphql(read_gql("viewer", true)).expect("ok");
    assert_eq!(interactive.kind_str(), "ok");
    assert_eq!(transport.requests().len(), 2);
}

/// ts: reserves an operation's observed cost so concurrent background reads cannot overspend
#[test]
fn reserves_an_operation_observed_cost_so_concurrent_background_reads_cannot_overspend() {
    let gate_release = Arc::new(AtomicBool::new(false));
    let call = Arc::new(AtomicUsize::new(0));
    let call_cb = Arc::clone(&call);
    let gate_release_cb = Arc::clone(&gate_release);
    let (api, _, _, _, transport) = harness(move |_, _| {
        let n = call_cb.fetch_add(1, Ordering::SeqCst);
        if n > 0 {
            while !gate_release_cb.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
        }
        json_response(rate_limit_body(540, 5_000, 20, T0 + 3_600_000), 200, &[])
    });
    api.graphql(read_gql("batch", false)).expect("ok");

    let handles: Vec<_> = (0..3)
        .map(|_| {
            let a = Arc::clone(&api);
            thread::spawn(move || a.graphql(read_gql("batch", false)).expect("ok").kind_str())
        })
        .collect();
    thread::sleep(Duration::from_millis(30));
    gate_release.store(true, Ordering::SeqCst);
    let mut outcomes: Vec<&str> = handles.into_iter().map(|h| h.join().expect("join")).collect();
    outcomes.sort();
    assert_eq!(transport.requests().len(), 3, "only two 20-point reads fit above the 500-point reserve");
    assert_eq!(outcomes, vec!["ok", "ok", "rate-limited"]);
}

/// ts: ignores a reading from an earlier window that arrives late
#[test]
fn ignores_a_reading_from_an_earlier_window_that_arrives_late() {
    let body = Arc::new(Mutex::new(rate_limit_body(4_000, 5_000, 1, T0 + 3_600_000)));
    let body_cb = Arc::clone(&body);
    let (api, gate, _, _, _) = harness(move |_, _| json_response(body_cb.lock().expect("lock").clone(), 200, &[]));
    api.graphql(read_gql("viewer", false)).expect("ok");
    *body.lock().expect("lock") = rate_limit_body(100, 5_000, 1, T0 - 1);
    api.graphql(read_gql("viewer", false)).expect("ok");
    assert_eq!(gate.budget.snapshot("github.com:token-a").map(|s| s.remaining), Some(4_000));
}

/// ts: treats a GraphQL RATE_LIMITED answer as spent until reset
#[test]
fn treats_a_graphql_rate_limited_answer_as_spent_until_reset() {
    let reset = (T0 + 1_800_000) / 1_000;
    let reset_str = reset.to_string();
    let (api, _, _, _, transport) = harness(move |_, _| {
        json_response(
            json!({ "errors": [{ "type": "RATE_LIMITED", "message": "API rate limit exceeded for user." }] }),
            200,
            &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", &reset_str)],
        )
    });
    let first = api.graphql(read_gql("viewer", false)).expect("ok");
    assert!(matches!(first, GitHubApiResult::RateLimited { retry_at: Some(t), .. } if t == reset * 1_000));
    let second = api.graphql(read_gql("viewer", false)).expect("ok");
    assert!(matches!(second, GitHubApiResult::RateLimited { sent: false, .. }));
    assert_eq!(transport.requests().len(), 1);
}

/// ts: releases a reservation when the caller aborts
#[test]
fn releases_a_reservation_when_the_caller_aborts() {
    let hang = Arc::new(AtomicBool::new(false));
    let hang_cb = Arc::clone(&hang);
    let (api, _, _, _, transport) = harness(move |_, req| {
        if hang_cb.load(Ordering::SeqCst) {
            while !req.cancel.as_ref().is_some_and(CancelToken::is_aborted) {
                thread::sleep(Duration::from_millis(5));
            }
            return Err(TransportError::Aborted);
        }
        json_response(rate_limit_body(520, 5_000, 20, T0 + 3_600_000), 200, &[])
    });
    api.graphql(read_gql("batch", false)).expect("ok");
    hang.store(true, Ordering::SeqCst);
    let cancel = CancelToken::new();
    let mut req = read_gql("batch", false);
    req.cancel = Some(cancel.clone());
    let api_c = Arc::clone(&api);
    let handle = thread::spawn(move || api_c.graphql(req));
    thread::sleep(Duration::from_millis(20));
    cancel.abort();
    assert_eq!(handle.join().expect("join"), Err(GitHubApiError::Aborted));

    hang.store(false, Ordering::SeqCst);
    let next = api.graphql(read_gql("batch", false)).expect("ok");
    assert_eq!(next.kind_str(), "ok", "the aborted request's points must be returned to the budget");
    assert_eq!(transport.requests().len(), 3);
}

/// ts: accounts usage per operation without exposing credentials
#[test]
fn accounts_usage_per_operation_without_exposing_credentials() {
    let (api, gate, clock, logs, _) = harness(|req, _| {
        if req.json.is_some() {
            json_response(rate_limit_body(4_990, 5_000, 3, T0 + 3_600_000), 200, &[])
        } else {
            json_response(json!({ "message": "rate limit" }), 429, &[])
        }
    });
    api.graphql(read_gql("pr.summary.batch", false)).expect("ok");
    api.graphql(read_gql("pr.summary.batch", false)).expect("ok");
    api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");
    api.rest(GitHubRestRequest::get("github.com", "repo", "/repos/acme/app")).expect("ok");

    let snapshot = gate.ledger.snapshot();
    assert_eq!(snapshot.totals, GitHubUsageTotals { requests: 3, points: 6, rate_limited: 1, refusals: 1 });
    let batch = snapshot.operations.iter().find(|u| u.operation == "pr.summary.batch");
    assert_eq!(batch.map(|u| u.requests), Some(2));
    assert_eq!(snapshot.scopes.first().map(|s| s.host.as_str()), Some("github.com"));
    assert!(!serde_json::to_string(&snapshot).expect("json").contains("token-a"));

    assert!(logs.lock().expect("lock").is_empty());
    clock.advance(10 * 60_000);
    api.graphql(read_gql("pr.summary.batch", false)).expect("ok");
    let logged = logs.lock().expect("lock").clone();
    assert_eq!(logged.len(), 1);
    assert!(logged[0].contains("pr.summary.batch=3"), "{}", logged[0]);
    assert!(!logged[0].contains("token-a"));
}

/// ts: adds the selection to the operation, not to fragments
#[test]
fn with_rate_limit_selection_adds_the_selection_to_the_operation_not_to_fragments() {
    let query = r#"fragment F on PullRequest { number } query Q($n: Int!) { repository(owner: "a", name: "b") { pullRequest(number: $n) { ...F } } }"#;
    let amended = with_rate_limit_selection(query);
    assert!(amended.contains("fragment F on PullRequest { number }"), "{amended}");
    assert!(
        regex::Regex::new(r"\}\s+rateLimit \{ cost limit remaining resetAt \}\s*\}$").expect("re").is_match(&amended),
        "{amended}"
    );
}

/// ts: leaves queries that already select it alone
#[test]
fn with_rate_limit_selection_leaves_queries_that_already_select_it_alone() {
    let query = "query { rateLimit { remaining } viewer { login } }";
    assert_eq!(with_rate_limit_selection(query), query);
}
