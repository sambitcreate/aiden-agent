//! port-of: main/services/mcp-failure-diagnostics.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_analytics::diagnostic_contract::{EventInput, create_event, ms_from_iso};
use aiden_json::{Value, json};
use aiden_mcp::catalog::ConnectorCatalogEntry;
use aiden_mcp::controls::{
    Admission, IsCurrent, McpAuthorizeOutcome, McpControlDependencies, McpControls, McpDraftCredentials,
    McpPendingLaunchApproval, McpSignInState,
};
use aiden_mcp::dependents::McpServerDependents;
use aiden_mcp::failure_diagnostics::{
    McpDiagnosticPhase, McpDiagnosticServer, McpDiagnosticsReporter, McpFailureClassification, McpFailureEvent,
    McpFailureReport, McpTimers, classify_mcp_failure, mcp_diagnostic_host_kind, mcp_failure_event,
};
use aiden_mcp::mac_apps::McpMacAppStatus;
use aiden_mcp::presets::McpPresetHost;
use aiden_mcp::rpc::{AbortSignal, McpClient, McpError, Transport};
use aiden_mcp::server::McpTransport;
use aiden_mcp::status_events::McpLiveStatus;
use aiden_mcp::status_events::McpToolSummary;
use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};
use futures_util::future::BoxFuture;

fn remote() -> McpDiagnosticServer {
    McpDiagnosticServer::http("linear", "https://mcp.linear.app/mcp")
}

fn local() -> McpDiagnosticServer {
    McpDiagnosticServer::stdio("files")
}

/// What the journal would store: the input after the contract's allowlist.
fn recorded(input: EventInput) -> aiden_analytics::diagnostic_contract::Event {
    create_event(input, "session-test", ms_from_iso("2026-10-21T00:00:00Z").expect("epoch"))
}

fn field<'a>(event: &'a aiden_analytics::diagnostic_contract::Event, key: &str) -> Option<&'a Value> {
    event.field(key)
}

fn field_text(event: &aiden_analytics::diagnostic_contract::Event, key: &str) -> Option<String> {
    field(event, key).and_then(Value::as_str).map(str::to_owned)
}

fn classified(error: &McpError, transport: McpTransport) -> McpFailureClassification {
    classify_mcp_failure(error, Some(transport))
}

fn tls_error(errno: &str) -> McpError {
    McpError::io("fetch failed")
        .with_class("TypeError")
        .with_cause(McpError::io("certificate has expired").with_errno(errno))
}

fn type_error(errno: &str) -> McpError {
    McpError::io("fetch failed").with_class("TypeError").with_cause(McpError::io("refused").with_errno(errno))
}

fn oauth_error(code: &str) -> McpError {
    McpError::io(format!("OAuth error {code}")).with_class("OAuthError").with_code(code)
}

fn registration_error(status: u16, body: &str) -> McpError {
    let code =
        aiden_json::parse(body).ok().and_then(|value| value.get("error").and_then(Value::as_str).map(str::to_owned));
    let mut error = McpError::io("OAuth registration failed").with_class("OAuthRegistrationError").with_status(status);
    if let Some(code) = code {
        error = error.with_code(code);
    }
    error
}

fn plain_error(class: &'static str, message: &str) -> McpError {
    McpError::io(message).with_class(class)
}

/// ts: classifies Pi transport errors with HTTP status
#[test]
fn classifies_pi_transport_errors_with_http_status() {
    let unavailable = classified(&McpError::http(503, "MCP HTTP request failed with status 503"), McpTransport::Http);
    assert_eq!(unavailable.failure, "http-5xx");
    assert_eq!(unavailable.http_status, Some(503));
    assert_eq!(unavailable.code, "service-unavailable");
    assert_eq!(unavailable.error_class, "McpHttpError");

    assert_eq!(classified(&McpError::http(404, "not found"), McpTransport::Http).failure, "http-4xx");
    // Pi raises McpHttpError for a 2xx it cannot use.
    let accepted = classified(&McpError::http(200, "MCP server returned unsupported content type"), McpTransport::Http);
    assert_eq!(accepted.failure, "protocol");
    assert_eq!(accepted.http_status, Some(200));
    assert_eq!(accepted.code, "contract-rejected");
    let unauthorized = classified(&McpError::auth_required(Some(401)), McpTransport::Http);
    assert_eq!(unauthorized.failure, "auth-required");
    assert_eq!(unauthorized.http_status, Some(401));
    assert_eq!(unauthorized.error_class, "McpAuthRequiredError");
    let forbidden = classified(&McpError::http(403, "MCP HTTP request failed with status 403"), McpTransport::Http);
    assert_eq!(forbidden.failure, "auth-rejected");
    assert_eq!(forbidden.code, "authentication-failed");
    assert_eq!(classified(&McpError::session_expired(), McpTransport::Http).failure, "session-expired");
    assert_eq!(classified(&McpError::protocol(-32601, "Method not found"), McpTransport::Http).failure, "protocol");
}

/// ts: classifies a real refused connection with its errno
#[test]
fn classifies_a_real_refused_connection_with_its_errno() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let refused = std::net::TcpStream::connect(("127.0.0.1", port)).expect_err("refused");
    assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
    let cause = McpError::io("refused").with_errno("ECONNREFUSED");
    let error = McpError::io("fetch failed").with_class("TypeError").with_cause(cause);
    let classified_error = classified(&error, McpTransport::Http);
    assert_eq!(classified_error.failure, "network");
    assert_eq!(classified_error.errno.as_deref(), Some("ECONNREFUSED"));
    assert_eq!(classified_error.code, "network-failed");
    assert_eq!(classified_error.error_class, "TypeError");
    // An unavailable refresh keeps its own class and still records the cause's errno.
    let refresh =
        McpError::io("refresh unavailable").with_class("McpOAuthRefreshUnavailableError").with_cause(error.clone());
    let refresh = classified(&refresh, McpTransport::Http);
    assert_eq!(refresh.failure, "auth-refresh-unavailable");
    assert_eq!(refresh.errno.as_deref(), Some("ECONNREFUSED"));
    assert_eq!(refresh.error_class, "McpOAuthRefreshUnavailableError");
}

/// ts: classifies TLS and timeout causes behind fetch's TypeError
#[test]
fn classifies_tls_and_timeout_causes_behind_fetchs_type_error() {
    let tls = tls_error("CERT_HAS_EXPIRED");
    assert_eq!(classified(&tls, McpTransport::Http).failure, "tls");
    assert_eq!(classified(&tls, McpTransport::Http).errno.as_deref(), Some("CERT_HAS_EXPIRED"));
    let connect_timeout = tls_error("UND_ERR_CONNECT_TIMEOUT");
    assert_eq!(classified(&connect_timeout, McpTransport::Http).failure, "timeout");
    assert_eq!(classified(&McpError::timeout(30_000), McpTransport::Http).failure, "timeout");
    assert_eq!(
        classified(&aiden_mcp::diagnostics::as_mcp_deadline_error(McpError::timeout(30_000)), McpTransport::Http)
            .failure,
        "timeout"
    );
    assert_eq!(classified(&McpError::cancelled("stopped"), McpTransport::Http).failure, "cancelled");
    assert_eq!(
        classified(&plain_error("McpOAuthCancelledError", "cancelled"), McpTransport::Http).failure,
        "cancelled"
    );
}

/// ts: classifies real platform aborts and timeouts
#[test]
fn classifies_real_platform_aborts_and_timeouts() {
    // The platform's abort/timeout reasons carry these class names (`DOMException.name`).
    let aborted = plain_error("AbortError", "The operation was aborted.");
    assert_eq!(classified(&aborted, McpTransport::Http).failure, "cancelled");
    assert_eq!(classified(&aborted, McpTransport::Http).error_class, "AbortError");
    let timed_out = plain_error("TimeoutError", "The operation timed out.");
    let timed_out = classified(&timed_out, McpTransport::Http);
    assert_eq!(timed_out.failure, "timeout");
    assert_eq!(timed_out.code, "timed-out");
    assert_eq!(timed_out.error_class, "TimeoutError");
    // A wrapper whose cause is the platform abort.
    let wrapper = McpError::io("Bot inventory stopped").with_cause(aborted);
    assert_eq!(classified(&wrapper, McpTransport::Http).failure, "cancelled");
}

/// ts: classifies OAuth failures with the registered error code
#[test]
fn classifies_oauth_failures_with_the_registered_error_code() {
    let grant = classified(&oauth_error("invalid_grant"), McpTransport::Http);
    assert_eq!(grant.failure, "oauth-error");
    assert_eq!(grant.oauth_error.as_deref(), Some("invalid_grant"));
    assert_eq!(grant.code, "authentication-failed");
    // A server-invented code is never recorded verbatim.
    assert_eq!(
        classified(&oauth_error("tenant_acme_blocked"), McpTransport::Http).oauth_error.as_deref(),
        Some("other")
    );
    let registration = classified(
        &registration_error(403, r#"{"error":"invalid_client_metadata","error_description":"redirect not allowed"}"#),
        McpTransport::Http,
    );
    assert_eq!(registration.failure, "oauth-registration-rejected");
    assert_eq!(registration.http_status, Some(403));
    assert_eq!(registration.oauth_error.as_deref(), Some("invalid_client_metadata"));
    assert_eq!(classified(&registration_error(403, "<html>Forbidden</html>"), McpTransport::Http).oauth_error, None);
    assert_eq!(
        classified(&plain_error("OAuthIssuerMismatchError", "issuer mismatch"), McpTransport::Http).failure,
        "oauth-issuer-mismatch"
    );
    let callback = plain_error("McpOAuthCallbackError", "callback failed").with_code("access_denied");
    assert_eq!(classified(&callback, McpTransport::Http).oauth_error.as_deref(), Some("access_denied"));
    assert_eq!(
        classified(&plain_error("McpOAuthSignInRequiredError", "sign in"), McpTransport::Http).failure,
        "auth-required"
    );
}

fn stdio_options(command: &str, args: Vec<&str>) -> McpStdioTransportOptions {
    McpStdioTransportOptions {
        command: command.to_owned(),
        args: args.into_iter().map(str::to_owned).collect(),
        environment: aiden_core::EnvSnapshot::capture(aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS),
        ..McpStdioTransportOptions::default()
    }
}

/// ts: classifies stdio launch and exit failures from the real transport
#[tokio::test]
async fn classifies_stdio_launch_and_exit_failures_from_the_real_transport() {
    let transport = StdioTransport::new(stdio_options("/nonexistent-aiden-dir/server", Vec::new()));
    let spawn_error = transport.start().await.expect_err("spawn fails");
    let spawn = classified(&spawn_error, McpTransport::Stdio);
    assert_eq!(spawn.failure, "stdio-spawn");
    assert_eq!(spawn.errno.as_deref(), Some("ENOENT"));
    assert_eq!(spawn.code, "launch-failed");

    let client = Arc::new(McpClient::new("aiden-test", "1"));
    let transport = StdioTransport::new(stdio_options("sh", vec!["-c", "exit 3"]));
    let exit_error = tokio::time::timeout(Duration::from_secs(10), client.connect(transport))
        .await
        .expect("connect settles")
        .expect_err("child exits");
    assert_eq!(classified(&exit_error, McpTransport::Stdio).failure, "stdio-exit");
    // Writing to an exited child's stdin can raise EPIPE (or a closed-pipe errno) before the close
    // event settles; on stdio that is stdio-exit, on http it is network.
    let broken_pipe = McpError::io("write EPIPE").with_errno("EPIPE");
    let stdio_broken_pipe = classified(&broken_pipe, McpTransport::Stdio);
    assert_eq!(stdio_broken_pipe.failure, "stdio-exit");
    assert_eq!(stdio_broken_pipe.code, "service-unavailable");
    assert_eq!(stdio_broken_pipe.errno.as_deref(), Some("EPIPE"));
    assert_eq!(classified(&broken_pipe, McpTransport::Http).failure, "network");
    for code in ["EOF", "ECONNRESET", "ERR_STREAM_DESTROYED", "ERR_STREAM_WRITE_AFTER_END"] {
        let pipe_error = McpError::io(format!("stdio {code}")).with_errno(code);
        assert_eq!(classified(&pipe_error, McpTransport::Stdio).failure, "stdio-exit", "{code}");
    }
    assert_eq!(
        classified(&McpError::io("read ECONNRESET").with_errno("ECONNRESET"), McpTransport::Http).failure,
        "network"
    );
    assert_eq!(classified(&McpError::closed(), McpTransport::Stdio).failure, "stdio-exit");
    assert_eq!(classified(&McpError::closed(), McpTransport::Http).failure, "connection-closed");
    assert_eq!(classified(&McpError::approval_required("Files"), McpTransport::Stdio).failure, "stdio-approval");
    assert_eq!(classified(&McpError::oversized(1_048_576), McpTransport::Stdio).failure, "oversized");
}

/// ts: recorded MCP failure events carry the classification, host and transport
#[test]
fn recorded_mcp_failure_events_carry_the_classification_host_and_transport() {
    let event = recorded(mcp_failure_event(
        McpFailureEvent::Degraded,
        Some(&remote()),
        &McpError::http(502, "bad gateway"),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    ));
    assert_eq!(event.event, "mcp-degraded");
    assert_eq!(field_text(&event, "mcpFailure").as_deref(), Some("http-5xx"));
    assert_eq!(field(&event, "httpStatus").and_then(Value::as_i64), Some(502));
    assert_eq!(field_text(&event, "transport").as_deref(), Some("http"));
    assert_eq!(field_text(&event, "serverHost").as_deref(), Some("mcp.linear.app"));
    let server_ref = field_text(&event, "serverRef").expect("serverRef");
    assert_eq!(server_ref.len(), 16);
    assert!(server_ref.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(field_text(&event, "errorType").as_deref(), Some("McpHttpError"));
    assert_eq!(field_text(&event, "failurePhase").as_deref(), Some("mcp-prewarm"));

    let stdio = recorded(mcp_failure_event(
        McpFailureEvent::Degraded,
        Some(&local()),
        &McpError::approval_required("Files"),
        &McpFailureReport::new(McpDiagnosticPhase::ToolDiscovery),
    ));
    assert_eq!(field_text(&stdio, "failurePhase").as_deref(), Some("mcp-stdio-approval"));
    assert_eq!(field(&stdio, "serverHost"), None);
    assert_eq!(field_text(&stdio, "transport").as_deref(), Some("stdio"));
}

/// ts: caller extras never replace the classification
#[test]
fn caller_extras_never_replace_the_classification() {
    let event = recorded(mcp_failure_event(
        McpFailureEvent::Degraded,
        Some(&remote()),
        &McpError::http(503, "down"),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm).extra(aiden_analytics::diagnostic_contract::fields([
            ("mcpFailure", Value::from("unknown")),
            ("failurePhase", Value::from("mcp-sign-in")),
            ("backoffMs", Value::from(500)),
        ])),
    ));
    assert_eq!(field_text(&event, "mcpFailure").as_deref(), Some("http-5xx"));
    assert_eq!(field_text(&event, "failurePhase").as_deref(), Some("mcp-prewarm"));
    assert_eq!(field(&event, "backoffMs").and_then(Value::as_i64), Some(500));
}

/// ts: hosts outside the bundled connectors are recorded only as a category
#[test]
fn hosts_outside_the_bundled_connectors_are_recorded_only_as_a_category() {
    let cases: [(&str, &str); 11] = [
        ("http://192.168.1.20:8080/mcp", "private-ip"),
        ("http://10.0.0.5/mcp", "private-ip"),
        ("http://100.101.102.103/mcp", "private-ip"),
        ("http://[fd00::1]/mcp", "private-ip"),
        ("http://localhost:3000/mcp", "loopback"),
        ("http://127.0.0.1:3845/mcp", "loopback"),
        ("http://[::1]/mcp", "loopback"),
        ("https://203.0.113.9/mcp", "public-ip"),
        ("https://jdoe-macbook.tail1234.ts.net/mcp", "custom"),
        ("https://acme.atlassian.net/mcp", "custom"),
        ("https://acme.mcp.linear.app/mcp", "custom"),
    ];
    for (url, kind) in cases {
        let server = McpDiagnosticServer::http("custom", url);
        let event = recorded(mcp_failure_event(
            McpFailureEvent::Degraded,
            Some(&server),
            &McpError::timeout(1),
            &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
        ));
        assert_eq!(field_text(&event, "serverHostKind").as_deref(), Some(kind), "{url}");
        assert_eq!(field(&event, "serverHost"), None, "{url}");
        let serialized = event.to_value();
        let serialized = aiden_json::to_string(&serialized);
        for fragment in [
            "192.168",
            "10.0.0.5",
            "100.101",
            "fd00",
            "localhost",
            "127.0.0.1",
            "::1",
            "203.0.113",
            "jdoe",
            "ts.net",
            "acme",
        ] {
            assert!(!serialized.contains(fragment), "{fragment} leaked for {url}");
        }
    }
    // A bundled connector's own public endpoint is named.
    let linear = recorded(mcp_failure_event(
        McpFailureEvent::Degraded,
        Some(&remote()),
        &McpError::timeout(1),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    ));
    assert_eq!(field_text(&linear, "serverHost").as_deref(), Some("mcp.linear.app"));
    assert_eq!(field(&linear, "serverHostKind"), None);
    // A non-connector host is always a category, never a name.
    assert_eq!(mcp_diagnostic_host_kind("127.0.0.1"), "loopback");
}

/// ts: recorded events never contain URLs, paths, tokens, client secrets or stdio arguments
#[tokio::test]
async fn recorded_events_never_contain_urls_paths_tokens_client_secrets_or_stdio_arguments() {
    // The port is matched with its colon: bare digits also occur by chance in the random
    // serverRef hash.
    let secrets = [
        "user-SECRET",
        "pw-SECRET",
        "SECRETPATH",
        "SECRET-QUERY",
        "SECRET-FRAGMENT",
        ":8443",
        "SECRET-CLIENT",
        "SECRET-BODY",
        "SECRET-URI",
        "SECRET-ARG",
        "SECRET-ENV",
        "secret-bin",
        "SECRET-DATA",
        "example.com",
    ];
    let server = McpDiagnosticServer::http(
        "custom-SECRETPATH",
        "https://user-SECRET:pw-SECRET@mcp.example.com:8443/v1/SECRETPATH?access_token=SECRET-QUERY#SECRET-FRAGMENT",
    );
    let stdio_server = McpDiagnosticServer::stdio("local");
    let mut options = stdio_options("/Users/someone/secret-bin/server", vec!["--api-key", "SECRET-ARG"]);
    options.env.insert("TOKEN".to_owned(), "SECRET-ENV".to_owned());
    let spawn_error = StdioTransport::new(options).start().await.expect_err("spawn fails");
    // The Rust spawn error carries the OS message, never the arguments (unlike Node's `spawn`
    // error); the assertions below are the contract that matters.
    let errors: [(&McpDiagnosticServer, McpError); 6] = [
        (&server, oauth_error("invalid_client").with_message("client_secret=SECRET-CLIENT was rejected")),
        (&server, registration_error(400, r#"{"error":"invalid_client_metadata","error_description":"SECRET-BODY"}"#)),
        (&server, McpError::http(500, "POST SECRET-BODY failed")),
        (&server, McpError::protocol(-32000, "SECRET-DATA")),
        (&server, type_error("ECONNREFUSED").with_message("Could not reach SECRETPATH")),
        (&stdio_server, spawn_error),
    ];
    for (target, error) in errors {
        for event in [McpFailureEvent::Degraded, McpFailureEvent::Failed] {
            let serialized = aiden_json::to_string(
                &recorded(mcp_failure_event(
                    event,
                    Some(target),
                    &error,
                    &McpFailureReport::new(McpDiagnosticPhase::SignIn),
                ))
                .to_value(),
            );
            for secret in secrets {
                assert!(!serialized.contains(secret), "{secret} leaked into {serialized}");
            }
            assert!(!serialized.contains("https:"), "{serialized}");
            assert!(!serialized.contains("http:"), "{serialized}");
            assert!(!serialized.contains("/v1/"), "{serialized}");
        }
    }
    let remote_event = recorded(mcp_failure_event(
        McpFailureEvent::Degraded,
        Some(&server),
        &oauth_error("invalid_client"),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    ));
    assert_eq!(field(&remote_event, "serverHost"), None);
    assert_eq!(field_text(&remote_event, "serverHostKind").as_deref(), Some("custom"));
    assert_eq!(field_text(&remote_event, "oauthError").as_deref(), Some("invalid_client"));
}

#[derive(Default)]
struct FakeTimers {
    next: AtomicU64,
    callbacks: Mutex<BTreeMap<u64, Arc<dyn Fn() + Send + Sync>>>,
}

impl McpTimers for FakeTimers {
    fn set(&self, _delay: Duration, callback: Arc<dyn Fn() + Send + Sync>) -> u64 {
        let handle = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.callbacks.lock().unwrap_or_else(PoisonError::into_inner).insert(handle, callback);
        handle
    }

    fn clear(&self, handle: u64) {
        self.callbacks.lock().unwrap_or_else(PoisonError::into_inner).remove(&handle);
    }
}

impl FakeTimers {
    /// Fire every timer armed right now; timers they re-arm wait for the next tick.
    fn tick(&self) {
        let callbacks: Vec<_> =
            std::mem::take(&mut *self.callbacks.lock().unwrap_or_else(PoisonError::into_inner)).into_values().collect();
        for callback in callbacks {
            callback();
        }
    }

    fn pending(&self) -> usize {
        self.callbacks.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

fn reporter(written: &Arc<Mutex<Vec<EventInput>>>, timers: &Arc<FakeTimers>) -> McpDiagnosticsReporter {
    let sink = written.clone();
    McpDiagnosticsReporter::with_timers(
        move |event| sink.lock().unwrap_or_else(PoisonError::into_inner).push(event.clone()),
        timers.clone(),
        60_000,
    )
}

/// ts: identical failures within the window become one line with a repeat count
#[test]
fn identical_failures_within_the_window_become_one_line_with_a_repeat_count() {
    let written: Arc<Mutex<Vec<EventInput>>> = Arc::new(Mutex::new(Vec::new()));
    let timers = Arc::new(FakeTimers::default());
    let reporter = reporter(&written, &timers);
    let failure = || McpError::http(503, "unavailable");
    let phase = McpFailureReport::new(McpDiagnosticPhase::ToolDiscovery);

    for _ in 0..5 {
        reporter.degraded(Some(&remote()), &failure(), &phase);
    }
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    assert_eq!(field(&recorded(written.lock().unwrap_or_else(PoisonError::into_inner)[0].clone()), "suppressed"), None);

    timers.tick();
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 2);
    let second = recorded(written.lock().unwrap_or_else(PoisonError::into_inner)[1].clone());
    assert_eq!(field(&second, "suppressed").and_then(Value::as_i64), Some(4));
    assert_eq!(field_text(&second, "mcpFailure").as_deref(), Some("http-5xx"));

    // A quiet window closes without a line; the next failure is written at once.
    timers.tick();
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 2);
    reporter.degraded(Some(&remote()), &failure(), &McpFailureReport::new(McpDiagnosticPhase::Prewarm));
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 3);

    // Another server is coalesced separately.
    reporter.degraded(Some(&local()), &McpError::closed(), &McpFailureReport::new(McpDiagnosticPhase::Prewarm));
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 4);
    reporter.shutdown();
}

/// ts: a server alternating between failures writes one line per failure per window; recovery flushes both once
#[test]
fn a_server_alternating_between_failures_writes_one_line_per_failure_per_window_recovery_flushes_both_once() {
    let written: Arc<Mutex<Vec<EventInput>>> = Arc::new(Mutex::new(Vec::new()));
    let timers = Arc::new(FakeTimers::default());
    let reporter = reporter(&written, &timers);
    let timeout = || McpError::timeout(30_000);
    let network = || type_error("ECONNREFUSED");

    for index in 0..6 {
        reporter.degraded(
            Some(&remote()),
            &if index % 2 == 1 { network() } else { timeout() },
            &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
        );
    }
    let failures = |written: &Arc<Mutex<Vec<EventInput>>>| -> Vec<String> {
        written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|event| field_text(&recorded(event.clone()), "mcpFailure").unwrap_or_default())
            .collect()
    };
    assert_eq!(failures(&written), vec!["timeout".to_owned(), "network".to_owned()]);

    reporter.recovered(&remote());
    reporter.recovered(&remote());
    let written_now = written.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let mut tail: Vec<(String, Option<String>, Option<i64>)> = written_now[2..]
        .iter()
        .map(|event| {
            let recorded = recorded(event.clone());
            (
                recorded.event.clone(),
                field_text(&recorded, "mcpFailure"),
                field(&recorded, "suppressed").and_then(Value::as_i64),
            )
        })
        .collect();
    let mut summaries = tail.drain(..2).collect::<Vec<_>>();
    summaries.sort_by(|left, right| left.1.cmp(&right.1));
    assert_eq!(
        summaries,
        vec![
            ("mcp-degraded".to_owned(), Some("network".to_owned()), Some(2)),
            ("mcp-degraded".to_owned(), Some("timeout".to_owned()), Some(2)),
        ]
    );
    assert_eq!(tail, vec![("mcp-recovered".to_owned(), None, None)]);
    let recovery = recorded(written_now.last().expect("recovery").clone());
    assert_eq!(recovery.outcome.map(|outcome| outcome.as_str()), Some("recovered"));
    assert_eq!(field_text(&recovery, "serverHost").as_deref(), Some("mcp.linear.app"));
    // The reference matches the degraded lines and differs between servers.
    assert_eq!(field_text(&recovery, "serverRef"), field_text(&recorded(written_now[0].clone()), "serverRef"));
    reporter.degraded(Some(&local()), &timeout(), &McpFailureReport::new(McpDiagnosticPhase::Prewarm));
    let last = recorded(written.lock().unwrap_or_else(PoisonError::into_inner).last().expect("local").clone());
    assert_ne!(field_text(&last, "serverRef"), field_text(&recovery, "serverRef"));

    // Nothing is pending after recovery: no timer writes later.
    let count = written.lock().unwrap_or_else(PoisonError::into_inner).len();
    for _ in 0..5 {
        timers.tick();
    }
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), count);
    // A server that never degraded reports no recovery.
    reporter.recovered(&McpDiagnosticServer::http("other", "https://mcp.notion.com/mcp"));
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), count);
    reporter.shutdown();
}

/// ts: shutdown writes pending counts and stops every timer
#[test]
fn shutdown_writes_pending_counts_and_stops_every_timer() {
    let written: Arc<Mutex<Vec<EventInput>>> = Arc::new(Mutex::new(Vec::new()));
    let timers = Arc::new(FakeTimers::default());
    let reporter = reporter(&written, &timers);
    reporter.degraded(
        Some(&remote()),
        &McpError::http(503, "unavailable"),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    );
    reporter.degraded(
        Some(&remote()),
        &McpError::http(503, "unavailable"),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    );
    reporter.shutdown();
    let suppressed: Vec<Option<i64>> = written
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|event| field(&recorded(event.clone()), "suppressed").and_then(Value::as_i64))
        .collect();
    assert_eq!(suppressed, vec![None, Some(1)]);
    assert_eq!(timers.pending(), 0);
    for _ in 0..10 {
        timers.tick();
    }
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 2);
    // After shutdown each failure is written as it comes, without a window.
    reporter.degraded(
        Some(&remote()),
        &McpError::http(503, "unavailable"),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    );
    reporter.degraded(
        Some(&remote()),
        &McpError::http(503, "unavailable"),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    );
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 4);
    timers.tick();
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 4);
}

struct DiagnosticDeps {
    reporter: Arc<McpDiagnosticsReporter>,
    signed_in: Arc<AtomicBool>,
    registration: McpError,
}

impl McpControlDependencies for DiagnosticDeps {
    fn owner(&self, _event: &str) -> Result<aiden_mcp::controls::McpControlOwner, String> {
        Ok(aiden_mcp::controls::McpControlOwner::new())
    }

    fn configured<'a>(&'a self, _server_id: &'a str) -> BoxFuture<'a, Option<aiden_mcp::server::McpServer>> {
        Box::pin(async { None })
    }

    fn authorize<'a>(
        &'a self,
        _server: &'a aiden_mcp::server::McpServer,
        _is_current: IsCurrent,
        _signal: &'a AbortSignal,
    ) -> BoxFuture<'a, Result<McpAuthorizeOutcome, McpError>> {
        Box::pin(async move {
            if self.signed_in.load(Ordering::SeqCst) {
                return Ok(McpAuthorizeOutcome { authorized: true, connection_error: None });
            }
            Err(self.registration.clone())
        })
    }

    fn report_authorize_failure(&self, server: &aiden_mcp::server::McpServer, error: &McpError) {
        self.reporter.sign_in_failed(&McpDiagnosticServer::from(server), error);
    }

    fn report_authorize_success(&self, server: &aiden_mcp::server::McpServer) {
        self.reporter.recovered(&McpDiagnosticServer::from(server));
    }

    fn cancel_authorization(&self, _server_id: &str) -> bool {
        false
    }

    fn sign_out<'a>(
        &'a self,
        _server: &'a aiden_mcp::server::McpServer,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn test_draft<'a>(
        &'a self,
        _server: &'a aiden_mcp::server::McpServer,
        _credentials: &'a McpDraftCredentials,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, aiden_mcp::controls::McpControlStatus> {
        Box::pin(async { aiden_mcp::controls::McpControlStatus::default() })
    }

    fn admit_saved<'a>(
        &'a self,
        _saved: &'a aiden_mcp::server::McpServer,
        operation: Admission<'a>,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<aiden_mcp::controls::McpControlStatus, String>> {
        Box::pin(async move { operation().await })
    }

    fn sign_in_state<'a>(&'a self, _server: &'a aiden_mcp::server::McpServer) -> BoxFuture<'a, McpSignInState> {
        Box::pin(async { McpSignInState::default() })
    }

    fn dependents<'a>(&'a self, _server_id: &'a str) -> BoxFuture<'a, McpServerDependents> {
        Box::pin(async { McpServerDependents::default() })
    }

    fn live_status(&self) -> Vec<McpLiveStatus> {
        Vec::new()
    }

    fn tool_list(&self, _server_id: &str) -> Option<Vec<McpToolSummary>> {
        None
    }

    fn pending_launch_approvals<'a>(&'a self) -> BoxFuture<'a, Vec<McpPendingLaunchApproval>> {
        Box::pin(async { Vec::new() })
    }

    fn approve_launch<'a>(
        &'a self,
        _server: &'a aiden_mcp::server::McpServer,
        _fingerprint: &'a str,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }

    fn launch_approved<'a>(&'a self, _server: &'a aiden_mcp::server::McpServer) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }

    fn mac_app_status<'a>(&'a self, _preset: &'a ConnectorCatalogEntry) -> BoxFuture<'a, McpMacAppStatus> {
        Box::pin(async { McpMacAppStatus::default() })
    }

    fn open_mac_app<'a>(
        &'a self,
        _preset: &'a ConnectorCatalogEntry,
        _is_current: IsCurrent,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

/// ts: a failed Authorize from Settings records a classified sign-in failure
#[tokio::test]
async fn a_failed_authorize_from_settings_records_a_classified_sign_in_failure() {
    let written: Arc<Mutex<Vec<EventInput>>> = Arc::new(Mutex::new(Vec::new()));
    let timers = Arc::new(FakeTimers::default());
    let reporter = Arc::new(reporter(&written, &timers));
    let deps = Arc::new(DiagnosticDeps {
        reporter: reporter.clone(),
        signed_in: Arc::new(AtomicBool::new(false)),
        registration: registration_error(403, r#"{"error":"invalid_client_metadata","client_secret":"SECRET-CLIENT"}"#),
    });
    let controls = McpControls::new(
        deps.clone(),
        McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/me".to_owned() },
    );
    let server = json!({
        "id": "custom-acme",
        "name": "Acme",
        "transport": "http",
        "url": "https://mcp.acme.test/v1?key=SECRET-QUERY",
        "oauth": true,
        "enabled": true,
    });
    let error = controls.authorize("settings", &server).await.expect_err("authorize fails");
    assert_eq!(error.to_string(), "OAuth registration failed");
    assert_eq!(written.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    let event = recorded(written.lock().unwrap_or_else(PoisonError::into_inner)[0].clone());
    assert_eq!(event.event, "mcp-failed");
    assert_eq!(event.outcome.map(|outcome| outcome.as_str()), Some("failed"));
    assert_eq!(field_text(&event, "failurePhase").as_deref(), Some("mcp-sign-in"));
    assert_eq!(field_text(&event, "mcpFailure").as_deref(), Some("oauth-registration-rejected"));
    assert_eq!(field(&event, "httpStatus").and_then(Value::as_i64), Some(403));
    assert_eq!(field_text(&event, "oauthError").as_deref(), Some("invalid_client_metadata"));
    assert_eq!(field_text(&event, "serverHostKind").as_deref(), Some("custom"));
    assert!(!aiden_json::to_string(&event.to_value()).contains("SECRET"));
    assert!(!aiden_json::to_string(&event.to_value()).contains("acme"));

    // A background failure, then a successful Authorize: recovery is written once.
    reporter.degraded(
        Some(&McpDiagnosticServer::from(&aiden_mcp::server::parse_mcp_server(&server).expect("server"))),
        &McpError::auth_required(Some(401)),
        &McpFailureReport::new(McpDiagnosticPhase::Prewarm),
    );
    deps.signed_in.store(true, Ordering::SeqCst);
    assert_eq!(
        controls.authorize("settings", &server).await.expect("authorize"),
        McpAuthorizeOutcome { authorized: true, connection_error: None }
    );
    let events: Vec<String> = written
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .skip(1)
        .map(|event| event.event.clone())
        .collect();
    assert_eq!(events, vec!["mcp-degraded".to_owned(), "mcp-recovered".to_owned()]);
    reporter.shutdown();
}
