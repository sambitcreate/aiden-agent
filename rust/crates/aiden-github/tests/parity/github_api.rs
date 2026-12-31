//! port-of: main/services/github/github-api.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use aiden_github::api::{
    CancelToken, GitHubApi, GitHubApiError, GitHubApiOptions, GitHubApiResult, GitHubGraphQlFieldError,
    GitHubGraphQlRequest, GitHubRestRequest, GitHubTransport, HttpRequest, HttpResponse, TransportError, UreqTransport,
};
use aiden_github::credentials::{
    GitHubCredential, GitHubCredentialMissingReason, GitHubCredentialProvider, GitHubCredentialResult,
    GitHubCredentialSource, GitHubCredentialSourceKind, GitHubCredentialSourceOptions,
};
use serde_json::{Value, json};
use url::Url;

use crate::support::{ManualClock, RecordedRequest, RecordingTransport, env_map, fixed_creds, json_response};

// 2026-10-07T20:00:00Z
const NOW: i64 = 1_791_403_200_000;

fn make_api(
    responder: impl Fn(&RecordedRequest, &HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync + 'static,
    tokens: &[(&str, &str)],
) -> (GitHubApi, Arc<RecordingTransport>) {
    let transport = RecordingTransport::new(responder);
    let client = GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(tokens),
        gate: None,
        transport: Some(transport.clone()),
        clock: Some(ManualClock::new(NOW)),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    });
    (client, transport)
}

/// ts: requests reach the API root for github.com, GHE.com and GHES
#[test]
fn requests_reach_the_api_root_for_github_com_ghe_com_and_ghes() {
    let (client, transport) = make_api(
        |_, _| json_response(json!({ "data": { "viewer": { "login": "me" } } }), 200, &[]),
        &[("github.com", "a"), ("acme.ghe.com", "b"), ("github.acme.test", "c")],
    );
    client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/acme/app")).expect("ok");
    client.rest(GitHubRestRequest::get("acme.ghe.com", "test.read", "/repos/acme/app")).expect("ok");
    client.rest(GitHubRestRequest::get("github.acme.test", "test.read", "/repos/acme/app")).expect("ok");
    client.graphql(GitHubGraphQlRequest::new("github.com", "test.read", "query { viewer { login } }")).expect("ok");
    client.graphql(GitHubGraphQlRequest::new("acme.ghe.com", "test.read", "query { viewer { login } }")).expect("ok");
    client
        .graphql(GitHubGraphQlRequest::new("github.acme.test", "test.read", "query { viewer { login } }"))
        .expect("ok");

    let reqs = transport.requests();
    let urls: Vec<&str> = reqs.iter().map(|r| r.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "https://api.github.com/repos/acme/app",
            "https://api.acme.ghe.com/repos/acme/app",
            "https://github.acme.test/api/v3/repos/acme/app",
            "https://api.github.com/graphql",
            "https://api.acme.ghe.com/graphql",
            "https://github.acme.test/api/graphql",
        ]
    );
    assert_eq!(reqs[0].headers.get("X-GitHub-Api-Version").map(String::as_str), Some("2022-11-28"));
}

/// ts: an unauthorized discovered host never receives the enterprise token
#[test]
fn an_unauthorized_discovered_host_never_receives_the_enterprise_token() {
    let transport =
        RecordingTransport::new(|_, _| json_response(json!({ "data": { "viewer": { "login": "me" } } }), 200, &[]));
    let credentials = Arc::new(GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(|| env_map(&[("GH_ENTERPRISE_TOKEN", "enterprise-secret")]))),
        known_hosts: Some(Arc::new(Vec::new)),
        gh_auth_token: Some(Arc::new(|_| panic!("gh must not run for an unauthorized host"))),
        ..Default::default()
    }));
    let client = GitHubApi::new(GitHubApiOptions {
        credentials,
        gate: None,
        transport: Some(transport.clone()),
        clock: Some(ManualClock::new(NOW)),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    });
    let attacker = client
        .graphql(GitHubGraphQlRequest::new("attacker.example", "test.read", "query { viewer { login } }"))
        .expect("ok");
    assert_eq!(attacker.kind_str(), "unavailable");
    assert!(transport.requests().is_empty());

    let configured = GitHubApi::new(GitHubApiOptions {
        credentials: Arc::new(GitHubCredentialSource::new(GitHubCredentialSourceOptions {
            env: Some(Arc::new(|| {
                env_map(&[("GH_ENTERPRISE_TOKEN", "enterprise-secret"), ("GH_HOST", "git.corp.example")])
            })),
            known_hosts: Some(Arc::new(Vec::new)),
            ..Default::default()
        })),
        gate: None,
        transport: Some(transport.clone()),
        clock: Some(ManualClock::new(NOW)),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    });
    let accepted = configured
        .graphql(GitHubGraphQlRequest::new("git.corp.example", "test.read", "query { viewer { login } }"))
        .expect("ok");
    assert_eq!(accepted.kind_str(), "ok");
    let reqs = transport.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].url, "https://git.corp.example/api/graphql");
    assert_eq!(reqs[0].headers.get("Authorization").map(String::as_str), Some("Bearer enterprise-secret"));
}

/// ts: each host's token is only ever sent to that host
#[test]
fn each_host_token_is_only_ever_sent_to_that_host() {
    let (client, transport) = make_api(
        |_, _| json_response(json!({}), 200, &[]),
        &[("github.com", "dotcom-secret"), ("github.acme.test", "enterprise-secret")],
    );
    client.rest(GitHubRestRequest::get("github.acme.test", "test.read", "/repos/acme/app")).expect("ok");
    client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/acme/app")).expect("ok");
    for req in transport.requests() {
        let url = Url::parse(&req.url).expect("url");
        let expected = if url.host_str() == Some("api.github.com") { "dotcom-secret" } else { "enterprise-secret" };
        assert_eq!(req.headers.get("Authorization").map(String::as_str), Some(format!("Bearer {expected}").as_str()));
    }
    let err1 = client.rest(GitHubRestRequest::get("github.com", "test.read", "//evil.test/steal")).expect_err("reject");
    assert!(err1.to_string().contains("relative"));
    let err2 =
        client.rest(GitHubRestRequest::get("github.com", "test.read", "https://evil.test/x")).expect_err("reject");
    assert!(err2.to_string().contains("relative"));
    assert_eq!(transport.requests().len(), 2);
}

/// ts: a credential issued for another host is refused before sending
#[test]
fn a_credential_issued_for_another_host_is_refused_before_sending() {
    struct WrongHostCreds;
    impl GitHubCredentialProvider for WrongHostCreds {
        fn resolve(&self, _host: &str) -> GitHubCredentialResult {
            GitHubCredentialResult::Ok(GitHubCredential {
                host: "github.com".into(),
                token: "dotcom-secret".into(),
                fingerprint: "x".into(),
                source: GitHubCredentialSourceKind::Environment,
            })
        }
        fn invalidate(&self, _host: &str, _fingerprint: Option<&str>) {}
    }

    let transport = RecordingTransport::new(|_, _| json_response(json!({}), 200, &[]));
    let client = GitHubApi::new(GitHubApiOptions {
        credentials: Arc::new(WrongHostCreds),
        gate: None,
        transport: Some(transport.clone()),
        clock: None,
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    });
    let res = client.rest(GitHubRestRequest::get("github.acme.test", "test.read", "/repos/a/b")).expect("ok");
    assert_eq!(res.kind_str(), "unavailable");
    assert!(transport.requests().is_empty());
}

/// ts: rate limits are recognized in every shape GitHub uses, with the right retry time
#[test]
fn rate_limits_are_recognized_in_every_shape_github_uses_with_the_right_retry_time() {
    let reset_seconds = NOW / 1_000 + 600;
    let reset_str = reset_seconds.to_string();
    let cases: Vec<(&str, Value, u16, Vec<(&str, String)>, Option<i64>)> = vec![
        (
            "429 with retry-after seconds",
            json!({ "message": "Too many" }),
            429,
            vec![("retry-after", "60".into())],
            Some(NOW + 60_000),
        ),
        (
            "403 with remaining 0",
            json!({ "message": "API rate limit exceeded" }),
            403,
            vec![("x-ratelimit-remaining", "0".into()), ("x-ratelimit-reset", reset_str.clone())],
            Some(reset_seconds * 1_000),
        ),
        (
            "403 with an HTTP-date retry-after",
            json!({ "message": "slow down" }),
            403,
            vec![("retry-after", "Wed, 07 Oct 2026 20:02:00 GMT".into())],
            Some(NOW + 120_000),
        ),
        (
            "403 secondary rate limit without headers",
            json!({ "message": "You have exceeded a secondary rate limit." }),
            403,
            vec![],
            None,
        ),
        (
            "403 secondary limit with leftover primary quota",
            json!({ "message": "You have exceeded a secondary rate limit." }),
            403,
            vec![("x-ratelimit-remaining", "4999".into()), ("x-ratelimit-reset", reset_str)],
            None,
        ),
    ];
    for (name, body, status, hdrs, expected_retry) in cases {
        let (client, _) = make_api(
            move |_, _| {
                let pairs: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
                json_response(body.clone(), status, &pairs)
            },
            &[("github.com", "dotcom-token")],
        );
        let res = client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/a/b")).expect("ok");
        match res {
            GitHubApiResult::RateLimited { retry_at, .. } => assert_eq!(retry_at, expected_retry, "{name}"),
            other => panic!("{name}: expected RateLimited, got {other:?}"),
        }
    }
}

/// ts: GraphQL rate limits are recognized from typed, header and untyped errors
#[test]
fn graphql_rate_limits_are_recognized_from_typed_header_and_untyped_errors() {
    let reset_str = (NOW / 1_000 + 300).to_string();
    let cases: Vec<(Value, Vec<(&str, String)>)> = vec![
        (
            json!({ "errors": [{ "type": "RATE_LIMITED", "message": "API rate limit exceeded for user." }] }),
            vec![("x-ratelimit-reset", reset_str.clone()), ("x-ratelimit-remaining", "0".into())],
        ),
        (
            json!({ "data": null, "errors": [{ "message": "Something went wrong" }] }),
            vec![("x-ratelimit-remaining", "0".into()), ("x-ratelimit-reset", reset_str)],
        ),
        (json!({ "errors": [{ "message": "API rate limit already exceeded for user ID 1." }] }), vec![]),
    ];
    for (body, hdrs) in cases {
        let (client, _) = make_api(
            move |_, _| {
                let pairs: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
                json_response(body.clone(), 200, &pairs)
            },
            &[("github.com", "dotcom-token")],
        );
        let res = client
            .graphql(GitHubGraphQlRequest::new("github.com", "test.read", "query { viewer { login } }"))
            .expect("ok");
        assert_eq!(res.kind_str(), "rate-limited");
    }
}

/// ts: a permission 403 is a failure, not a rate limit
#[test]
fn a_permission_403_is_a_failure_not_a_rate_limit() {
    let (client, _) = make_api(
        |_, _| {
            json_response(
                json!({ "message": "Resource not accessible by integration" }),
                403,
                &[("x-ratelimit-remaining", "4999")],
            )
        },
        &[("github.com", "dotcom-token")],
    );
    let res = client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/a/b")).expect("ok");
    assert_eq!(
        res,
        GitHubApiResult::Failed { status: Some(403), message: "Resource not accessible by integration".into() }
    );
}

/// ts: 304 is a success only when the request was conditional
#[test]
fn status_304_is_a_success_only_when_the_request_was_conditional() {
    let (client, _) = make_api(
        |_, _| {
            let mut headers = BTreeMap::new();
            headers.insert("etag".into(), "\"abc\"".into());
            Ok(HttpResponse { status: 304, headers, body: String::new() })
        },
        &[("github.com", "dotcom-token")],
    );
    let mut cond_req = GitHubRestRequest::get("github.com", "test.read", "/repos/a/b/pulls/1");
    cond_req.if_none_match = Some("\"abc\"".into());
    assert_eq!(client.rest(cond_req).expect("ok"), GitHubApiResult::NotModified { etag: Some("\"abc\"".into()) });

    let uncond = client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/a/b/pulls/1")).expect("ok");
    assert_eq!(uncond.kind_str(), "failed");
}

/// ts: GraphQL errors fail with GitHub's message; NOT_FOUND keeps partial data
#[test]
fn graphql_errors_fail_with_github_message_not_found_keeps_partial_data() {
    let (client, _) = make_api(
        |req, _| {
            let is_partial = req.json.as_ref().and_then(|j| j["query"].as_str()).is_some_and(|q| q.contains("partial"));
            if is_partial {
                json_response(
                    json!({ "data": { "a": { "id": 1 }, "b": null }, "errors": [{ "type": "NOT_FOUND", "message": "Could not resolve to a PullRequest." }] }),
                    200,
                    &[],
                )
            } else {
                json_response(
                    json!({ "data": null, "errors": [{ "type": "FORBIDDEN", "message": "Resource not accessible" }] }),
                    200,
                    &[],
                )
            }
        },
        &[("github.com", "dotcom-token")],
    );
    let failed = client.graphql(GitHubGraphQlRequest::new("github.com", "test.read", "query { x }")).expect("ok");
    assert_eq!(failed, GitHubApiResult::Failed { status: Some(200), message: "Resource not accessible".into() });

    let partial =
        client.graphql(GitHubGraphQlRequest::new("github.com", "test.read", "query partial { x }")).expect("ok");
    match partial {
        GitHubApiResult::NotFound { data, .. } => assert_eq!(data, Some(json!({ "a": { "id": 1 }, "b": null }))),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

/// ts: errors scoped to one field leave the rest of a GraphQL answer usable
#[test]
fn errors_scoped_to_one_field_leave_the_rest_of_a_graphql_answer_usable() {
    let (client, _) = make_api(
        |_, _| {
            json_response(
                json!({
                    "data": { "e0": { "nameWithOwner": "a/b" }, "e1": null },
                    "errors": [{ "type": "FORBIDDEN", "message": "Resource not accessible", "path": ["e1"] }]
                }),
                200,
                &[],
            )
        },
        &[("github.com", "dotcom-token")],
    );
    let res = client.graphql(GitHubGraphQlRequest::new("github.com", "test.read", "query { e0 e1 }")).expect("ok");
    match res {
        GitHubApiResult::Ok { data, errors, .. } => {
            assert_eq!(data, json!({ "e0": { "nameWithOwner": "a/b" }, "e1": null }));
            assert_eq!(
                errors,
                Some(vec![GitHubGraphQlFieldError {
                    r#type: Some("FORBIDDEN".into()),
                    message: Some("Resource not accessible".into()),
                    path: Some(vec![json!("e1")]),
                }])
            );
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: a 401 drops the token so the next request asks the credential source again
#[test]
fn a_401_drops_the_token_so_the_next_request_asks_the_credential_source_again() {
    let issued = Arc::new(AtomicUsize::new(0));
    let issued_cb = Arc::clone(&issued);
    let transport = RecordingTransport::new(|req, _| {
        if req.headers.get("Authorization").map(String::as_str) == Some("Bearer token-1") {
            json_response(json!({ "message": "Bad credentials" }), 401, &[])
        } else {
            json_response(json!({ "full_name": "a/b" }), 200, &[])
        }
    });
    let credentials = Arc::new(GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(Default::default)),
        gh_auth_token: Some(Arc::new(move |_| Ok(format!("token-{}", issued_cb.fetch_add(1, Ordering::SeqCst) + 1)))),
        ..Default::default()
    }));
    let client = GitHubApi::new(GitHubApiOptions {
        credentials,
        gate: None,
        transport: Some(transport.clone()),
        clock: None,
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    });
    assert_eq!(
        client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/a/b")).expect("ok").kind_str(),
        "unauthorized"
    );
    assert_eq!(
        client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/a/b")).expect("ok").kind_str(),
        "ok"
    );
    let auths: Vec<Option<String>> =
        transport.requests().into_iter().map(|r| r.headers.get("Authorization").cloned()).collect();
    assert_eq!(auths, vec![Some("Bearer token-1".into()), Some("Bearer token-2".into())]);
}

/// ts: a missing credential is reported without contacting GitHub
#[test]
fn a_missing_credential_is_reported_without_contacting_github() {
    let (client, transport) = make_api(|_, _| json_response(json!({}), 200, &[]), &[]);
    let res = client.rest(GitHubRestRequest::get("github.com", "test.read", "/repos/a/b")).expect("ok");
    assert_eq!(
        res,
        GitHubApiResult::Unavailable {
            reason: GitHubCredentialMissingReason::Unauthenticated,
            message: "Sign in.".into()
        }
    );
    assert!(transport.requests().is_empty());
}

/// ts: oversized responses and timeouts fail without hanging
#[test]
fn oversized_responses_and_timeouts_fail_without_hanging() {
    let capped = GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "t")]),
        gate: None,
        transport: Some(RecordingTransport::new(|_, _| Err(TransportError::ResponseTooLarge))),
        clock: None,
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: Some(1_024),
        user_agent: None,
    });
    assert_eq!(capped.rest(GitHubRestRequest::get("github.com", "test.read", "/x")).expect("ok").kind_str(), "failed");

    let slow = GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "t")]),
        gate: None,
        transport: Some(RecordingTransport::new(|_, _| Err(TransportError::Timeout))),
        clock: None,
        concurrency: None,
        background_concurrency: None,
        timeout_ms: Some(20),
        max_response_bytes: None,
        user_agent: None,
    });
    match slow.rest(GitHubRestRequest::get("github.com", "test.read", "/x")).expect("ok") {
        GitHubApiResult::Failed { message, .. } => assert!(message.contains("did not answer"), "{message}"),
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// The real transport, against a server that begins its answer and then says nothing more: the time
/// limit was over, and GitHub was reached (`AbortSignal.timeout` covers the body too).
#[test]
fn an_answer_that_stalls_half_way_is_a_timeout() {
    use std::io::{Read as _, Write as _};
    let server = aiden_core::spawn_lock::with_spawn_lock(|| std::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}/repos", server.local_addr().unwrap());
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let serving = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        assert!(stream.read(&mut [0; 4_096]).unwrap() > 0);
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"half\":").unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(20));
    });
    let request = HttpRequest {
        url,
        method: "GET".to_owned(),
        headers: BTreeMap::new(),
        body: None,
        timeout_ms: 500,
        max_response_bytes: 1_000,
        cancel: None,
    };
    assert_eq!(UreqTransport.send(request).unwrap_err(), TransportError::Timeout);
    drop(done);
    serving.join().unwrap();
}

/// ts: a caller abort rejects instead of becoming a GitHub failure
#[test]
fn a_caller_abort_rejects_instead_of_becoming_a_github_failure() {
    let cancel = CancelToken::new();
    let cancel_cb = cancel.clone();
    let client = GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "t")]),
        gate: None,
        transport: Some(RecordingTransport::new(move |_, _| {
            cancel_cb.abort();
            Err(TransportError::Aborted)
        })),
        clock: None,
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    });
    let mut req = GitHubRestRequest::get("github.com", "test.read", "/x");
    req.cancel = Some(cancel);
    assert_eq!(client.rest(req).expect_err("aborted"), GitHubApiError::Aborted);
}

struct GateTransport {
    active: Mutex<(usize, usize, usize, usize)>, // (active_total, peak_total, active_bg, peak_bg)
    started: Mutex<Vec<String>>,
    gates: Mutex<Vec<(String, Arc<(Mutex<bool>, Condvar)>)>>,
}

impl GateTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            active: Mutex::new((0, 0, 0, 0)),
            started: Mutex::new(Vec::new()),
            gates: Mutex::new(Vec::new()),
        })
    }

    fn release_one(&self, predicate: impl Fn(&str) -> bool) -> bool {
        let entry = {
            let mut g = self.gates.lock().expect("lock");
            g.iter().position(|(p, _)| predicate(p)).map(|i| g.remove(i))
        };
        if let Some((_, pair)) = entry {
            let (lock, cvar) = &*pair;
            *lock.lock().expect("lock") = true;
            cvar.notify_all();
            true
        } else {
            false
        }
    }

    fn release_all(&self) {
        let all: Vec<_> = std::mem::take(&mut *self.gates.lock().expect("lock"));
        for (_, pair) in all {
            let (lock, cvar) = &*pair;
            *lock.lock().expect("lock") = true;
            cvar.notify_all();
        }
    }

    fn wait_for_gates(&self, count: usize) {
        for _ in 0..200 {
            if self.gates.lock().expect("lock").len() >= count {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl GitHubTransport for GateTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let path = Url::parse(&request.url).expect("url").path().to_owned();
        let bg = path.starts_with("/bg/");
        self.started.lock().expect("lock").push(path.clone());
        {
            let mut st = self.active.lock().expect("lock");
            st.0 += 1;
            st.1 = st.1.max(st.0);
            if bg {
                st.2 += 1;
                st.3 = st.3.max(st.2);
            }
        }
        let pair = Arc::new((Mutex::new(false), Condvar::new()));
        self.gates.lock().expect("lock").push((path.clone(), Arc::clone(&pair)));
        let (lock, cvar) = &*pair;
        let mut done = lock.lock().expect("lock");
        while !*done {
            done = cvar.wait(done).expect("wait");
        }
        {
            let mut st = self.active.lock().expect("lock");
            st.0 -= 1;
            if bg {
                st.2 -= 1;
            }
        }
        json_response(json!({ "path": path }), 200, &[])
    }
}

/// ts: no more than eight requests are in flight at once
#[test]
fn no_more_than_eight_requests_are_in_flight_at_once() {
    let transport = GateTransport::new();
    let client = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "t")]),
        gate: None,
        transport: Some(transport.clone()),
        clock: None,
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    let handles: Vec<_> = (0..12)
        .map(|i| {
            let c = Arc::clone(&client);
            thread::spawn(move || {
                let mut req = GitHubRestRequest::get("github.com", "test.read", format!("/x/{i}"));
                req.interactive = true;
                c.rest(req)
            })
        })
        .collect();
    transport.wait_for_gates(8);
    thread::sleep(Duration::from_millis(20));
    assert_eq!(transport.active.lock().expect("lock").1, 8);
    while transport.release_one(|_| true) || handles.iter().any(|h| !h.is_finished()) {
        transport.release_all();
        thread::sleep(Duration::from_millis(5));
    }
    let ok_count =
        handles.into_iter().map(|h| h.join().expect("join").expect("ok")).filter(|r| r.kind_str() == "ok").count();
    assert_eq!(ok_count, 12);
    assert_eq!(transport.active.lock().expect("lock").1, 8);
}

/// ts: background requests keep interactive headroom and yield queued priority to interactive reads
#[test]
fn background_requests_keep_interactive_headroom_and_yield_queued_priority_to_interactive_reads() {
    let transport = GateTransport::new();
    let client = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "t")]),
        gate: None,
        transport: Some(transport.clone()),
        clock: None,
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));

    let mut handles = Vec::new();
    for i in 0..10 {
        let c = Arc::clone(&client);
        handles
            .push(thread::spawn(move || c.rest(GitHubRestRequest::get("github.com", "test.read", format!("/bg/{i}")))));
    }
    transport.wait_for_gates(6);
    thread::sleep(Duration::from_millis(30));
    {
        let st = transport.active.lock().expect("lock");
        assert_eq!(st.2, 6, "background reads stop at 6 to leave interactive headroom");
        assert_eq!(st.0, 6);
    }

    for i in 1..=2 {
        let c = Arc::clone(&client);
        handles.push(thread::spawn(move || {
            let mut req = GitHubRestRequest::get("github.com", "test.read", format!("/ui/{i}"));
            req.interactive = true;
            c.rest(req)
        }));
    }
    transport.wait_for_gates(8);
    assert_eq!(transport.active.lock().expect("lock").0, 8);
    assert!(transport.started.lock().expect("lock").contains(&"/ui/1".to_owned()));
    assert!(transport.started.lock().expect("lock").contains(&"/ui/2".to_owned()));

    let aborted_tok = CancelToken::new();
    let c_ab = Arc::clone(&client);
    let tok_clone = aborted_tok.clone();
    let aborted_handle = thread::spawn(move || {
        let mut req = GitHubRestRequest::get("github.com", "test.read", "/ui/aborted");
        req.interactive = true;
        req.cancel = Some(tok_clone);
        c_ab.rest(req)
    });
    let c_ui3 = Arc::clone(&client);
    handles.push(thread::spawn(move || {
        let mut req = GitHubRestRequest::get("github.com", "test.read", "/ui/3");
        req.interactive = true;
        c_ui3.rest(req)
    }));
    thread::sleep(Duration::from_millis(30));
    aborted_tok.abort();
    assert_eq!(aborted_handle.join().expect("join"), Err(GitHubApiError::Aborted));

    assert!(transport.release_one(|p| p.starts_with("/bg/")));
    for _ in 0..100 {
        if transport.started.lock().expect("lock").contains(&"/ui/3".to_owned()) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    {
        let started = transport.started.lock().expect("lock");
        assert!(
            started.contains(&"/ui/3".to_owned()),
            "queued interactive read starts ahead of queued background reads"
        );
        assert_eq!(started.iter().filter(|p| p.starts_with("/bg/")).count(), 6);
    }

    while handles.iter().any(|h| !h.is_finished()) {
        transport.release_all();
        thread::sleep(Duration::from_millis(5));
    }
    let ok_count =
        handles.into_iter().map(|h| h.join().expect("join").expect("ok")).filter(|r| r.kind_str() == "ok").count();
    assert_eq!(ok_count, 13);
    let st = transport.active.lock().expect("lock");
    assert_eq!(st.3, 6);
    assert_eq!(st.1, 8);
}
