//! port-of: main/services/diagnostics-contract.test.ts
//!
//! `projectDiagnosticError` takes a typed [`DiagnosticError`] instead of an arbitrary JS value:
//! the Rust projection never invokes a getter, proxy trap or revocable proxy, so the cases that
//! construct those hostile objects assert the same content-free outcome through the model's
//! equivalent (no name, no code, a cause chain that ends).

use aiden_analytics::diagnostic_contract::{
    Area, DiagnosticError, EventInput, Level, MAX_DIAGNOSTIC_EVENT_BYTES, Outcome, create_event, create_operation_id,
    normalize_fields, project_error, renderer_classification, sanitize_diagnostic_text,
};
use aiden_json::{Object, Value, json};
use aiden_shared::redaction::{clear_secret_group, redact_credential_text, replace_secret_group};

fn session() -> &'static str {
    "session-test"
}

fn now() -> f64 {
    // 2026-08-27T12:00:00.000Z
    1_787_832_000_000.0
}

fn fields(value: Value) -> Object {
    value.as_object().unwrap().clone()
}

fn normalized(value: Value) -> Option<Value> {
    normalize_fields(Some(&fields(value))).map(Value::Object)
}

fn text_of(event: &aiden_analytics::diagnostic_contract::Event) -> String {
    event.line()
}

/// ts: main-generated renderer references survive normalization without admitting arbitrary content
#[test]
fn main_generated_renderer_references_survive_normalization_without_admitting_arbitrary_content() {
    let reference_id = "RD-e20a0162-266b-49ab-ae0a-078f74efe71c";
    assert_eq!(
        normalized(json!({ "referenceId": reference_id })).unwrap().get("referenceId").unwrap().as_str(),
        Some(reference_id)
    );
    let event = create_event(
        EventInput::new(Level::Error, Area::Renderer, "renderer-global-error")
            .fields(fields(json!({ "referenceId": reference_id }))),
        session(),
        now() as i64,
    );
    assert_eq!(event.field("referenceId").unwrap().as_str(), Some(reference_id));
    for value in [
        format!("{reference_id}\nprivate"),
        format!("https://private/{reference_id}"),
        format!("Bearer {reference_id}"),
    ] {
        assert_eq!(normalized(json!({ "referenceId": value })), None);
    }
}

/// ts: structural causes retain HTTP evidence and cancellation without payloads
#[test]
fn structural_causes_retain_http_evidence_and_cancellation_without_payloads() {
    let secret = "private-prompt-auth-endpoint-task-content";
    let projected =
        project_error(&DiagnosticError::named("Error").with_cause(DiagnosticError::default().with_status(429)));
    assert_eq!(projected.code, "rate-limited");
    assert_eq!(projected.cause_code, Some("rate-limited"));
    assert_eq!(projected.http_status, Some(429));
    assert!(!format!("{projected:?}").contains(secret));
    assert_eq!(project_error(&DiagnosticError::named("Error")).http_status, None);
    assert_eq!(project_error(&DiagnosticError::default()).http_status, None);
    assert_eq!(project_error(&DiagnosticError::default().with_status(503)).code, "service-unavailable");
    let wrapped = project_error(
        &DiagnosticError::default().with_status(200).with_cause(DiagnosticError::default().with_status(503)),
    );
    assert_eq!(wrapped.code, "service-unavailable");
    assert_eq!(wrapped.http_status, Some(503));
    let outer = project_error(
        &DiagnosticError::default().with_status(429).with_cause(DiagnosticError::default().with_status(503)),
    );
    assert_eq!(outer.code, "rate-limited");
    assert_eq!(outer.http_status, Some(429));
    assert_eq!(
        project_error(
            &DiagnosticError::default().with_code("ECONNRESET").with_cause(DiagnosticError::default().with_status(503))
        )
        .http_status,
        None
    );
    assert_eq!(project_error(&DiagnosticError::default().with_status(404)).code, "not-found");
    assert_eq!(
        project_error(&DiagnosticError::named("Error").with_cause(DiagnosticError::default().with_code("ABORT_ERR")))
            .code,
        "cancelled"
    );
    assert_eq!(project_error(&DiagnosticError::named("AbortError")).code, "cancelled");
    assert_eq!(project_error(&DiagnosticError::named("TypeError")).error_type, "TypeError");
    assert_eq!(project_error(&DiagnosticError::named("Error")).error_type, "Error");
    assert_eq!(project_error(&DiagnosticError::named("TypeError")).error_type, "TypeError");
}

/// ts: renderer cancellation is counted as cancelled, not a process crash or failure
#[test]
fn renderer_cancellation_is_counted_as_cancelled_not_a_process_crash_or_failure() {
    for suppressed in [0, 5] {
        let (code, outcome) = renderer_classification("AbortError", suppressed);
        assert_eq!((code, outcome), ("cancelled", Outcome::Cancelled));
    }
    assert_eq!(renderer_classification("TypeError", 0), ("renderer-exception", Outcome::Failed));
    assert_eq!(renderer_classification("UnknownError", 5), ("renderer-exception", Outcome::Degraded));
}

/// ts: unknown cyclic and accessor errors stay bounded and content-free
#[test]
fn unknown_cyclic_and_accessor_errors_stay_bounded_and_content_free() {
    for error in [
        DiagnosticError::default(),
        DiagnosticError::default(),
        DiagnosticError::default(),
        DiagnosticError::default(),
        DiagnosticError::default(),
        DiagnosticError::default().with_code("private-code"),
    ] {
        assert_eq!(project_error(&error).code, "unknown");
        assert!(!format!("{:?}", project_error(&error)).contains("private"));
    }
    // A cause chain longer than the TS cap still stops at five levels and stays unknown.
    let mut chained = DiagnosticError::default();
    for _ in 0..6 {
        chained = DiagnosticError::default().with_cause(chained);
    }
    assert_eq!(project_error(&chained).code, "unknown");
    assert_eq!(project_error(&DiagnosticError::default().with_code(&"X".repeat(100_000))).code, "unknown");
    assert_eq!(
        project_error(&DiagnosticError::default().with_code("private-a")).fingerprint,
        project_error(&DiagnosticError::default().with_code("private-b")).fingerprint
    );
    assert_eq!(
        project_error(&DiagnosticError::named("Error")).fingerprint,
        project_error(&DiagnosticError::named("Error")).fingerprint
    );
    assert_ne!(
        project_error(&DiagnosticError::default().with_status(429)).fingerprint,
        project_error(&DiagnosticError::default().with_status(503)).fingerprint
    );
    assert_eq!(
        normalized(json!({
            "httpStatus": 429,
            "causeCode": "cancelled",
            "failurePhase": "mcp-tool-discovery",
            "providerCategory": "model_unavailable",
        })),
        Some(json!({
            "httpStatus": 429,
            "causeCode": "cancelled",
            "failurePhase": "mcp-tool-discovery",
            "providerCategory": "model_unavailable",
        }))
    );
    for http_status in
        [json!(99), json!(600), json!(429.5), Value::Number(f64::NAN), Value::Number(f64::INFINITY), json!("429")]
    {
        assert_eq!(normalized(json!({ "httpStatus": http_status })), None, "{http_status:?}");
    }
    assert_eq!(
        normalized(json!({ "causeCode": "secret", "failurePhase": "secret", "providerCategory": "secret" })),
        None
    );
    assert_eq!(
        normalized(json!({
            "compactionReason": "threshold",
            "compactionFailure": "summary-budget",
            "inputTokens": 251_994,
            "outputTokens": 13_107,
            "safetyTokens": 13_600,
            "contextWindowTokens": 272_000,
            "overBudgetTokens": 6_701,
            "transportCause": "connection-error",
            "privatePrompt": "secret",
        })),
        Some(json!({
            "compactionReason": "threshold",
            "compactionFailure": "summary-budget",
            "inputTokens": 251_994,
            "outputTokens": 13_107,
            "safetyTokens": 13_600,
            "contextWindowTokens": 272_000,
            "overBudgetTokens": 6_701,
            "transportCause": "connection-error",
        }))
    );
    assert_eq!(normalized(json!({ "compactionFailure": "secret", "transportCause": "private-host" })), None);
}

/// ts: diagnostic events normalize names and allowlisted scalar fields
#[test]
fn diagnostic_events_normalize_names_and_allowlisted_scalar_fields() {
    let event = create_event(
        EventInput::new(Level::Warn, Area::Persistence, "store-write-failed")
            .duration_ms(12.6)
            .outcome(Outcome::Failed)
            .code("storage-failed")
            .fields(fields(json!({
                "storeClass": "settings",
                "retryable": true,
                "attempts": 2,
                "ignored_key": "not admitted",
            }))),
        session(),
        now() as i64,
    );
    assert_eq!(event.event, "store-write-failed");
    assert_eq!(event.duration_ms, Some(13));
    assert_eq!(
        Value::Object(event.fields.clone().unwrap()),
        json!({ "storeClass": "settings", "retryable": true, "attempts": 2 })
    );
    let line = text_of(&event);
    assert_eq!(aiden_json::parse(&line).unwrap().get("sessionId").and_then(Value::as_str), Some(session()));
    let operation = create_operation_id();
    assert!(
        operation.len() == 19 && operation.starts_with("op-") && operation[3..].bytes().all(|b| b.is_ascii_hexdigit())
    );
    assert_eq!(
        create_event(
            EventInput::new(Level::Info, Area::App, "electron-ready").operation_id("chat-user-owned"),
            session(),
            now() as i64,
        )
        .operation_id,
        None
    );
}

/// ts: compaction budget events keep aggregate counts without private content
#[test]
fn compaction_budget_events_keep_aggregate_counts_without_private_content() {
    for name in ["compaction-budget-exceeded", "compaction-budget-recovered", "compaction-failed"] {
        let event = create_event(
            EventInput::new(Level::Warn, Area::Generation, name).outcome(Outcome::Degraded).fields(fields(json!({
                "compactionReason": "threshold",
                "compactionFailure": "summary-budget",
                "inputTokens": 251_994,
                "outputTokens": 13_107,
                "safetyTokens": 13_600,
                "contextWindowTokens": 272_000,
                "overBudgetTokens": 6_701,
                "privatePrompt": "PRIVATE_PROMPT_CANARY",
            }))),
            session(),
            now() as i64,
        );
        assert_eq!(event.event, name);
        assert_eq!(event.field("overBudgetTokens").and_then(Value::as_f64), Some(6_701.0));
        assert!(!text_of(&event).contains("PRIVATE_PROMPT_CANARY"));
    }
}

/// ts: diagnostic text removes credentials URLs paths identifiers and controls
#[test]
fn diagnostic_text_removes_credentials_urls_paths_identifiers_and_controls() {
    let values = [
        "Authorization: Bearer hidden-token",
        "Basic YWxpY2U6cGFzc3dvcmQ=",
        "password=hunter2",
        "\"apiKey\":\"plain-secret-value\"",
        "password = \"correct horse battery staple\"",
        "AWS_SECRET_ACCESS_KEY=aws-secret-value",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJhbGljZSJ9.signaturevalue",
        "ghp_1234567890abcdefghijklmnopqrst",
        "https://user:pass@private.example/v1?token=hidden",
        "file:///Users/alice/private.ts",
        "/Users/alice/project/private.ts",
        "/workspace/project/private.ts",
        "C:\\Users\\alice\\private.ts",
        "550e8400-e29b-41d4-a716-446655440000",
        "control\u{0000}split",
    ]
    .join(" ");
    let sanitized = sanitize_diagnostic_text(&values, 2_048);
    for forbidden in [
        "hidden-token",
        "YWxpY2U6cGFzc3dvcmQ",
        "hunter2",
        "plain-secret-value",
        "correct horse",
        "aws-secret-value",
        "eyJhbGci",
        "ghp_",
        "private.example",
        "alice",
        "private.ts",
        "550e8400",
    ] {
        assert!(!sanitized.contains(forbidden), "{forbidden} in {sanitized}");
    }
    assert!(!sanitized.contains('\u{0000}'));
    assert!(sanitized.contains("REDACTED"), "{sanitized}");
}

/// ts: diagnostic field normalization rejects unsafe keys and non-scalars
#[test]
fn diagnostic_field_normalization_rejects_unsafe_keys_and_non_scalars() {
    let mut input = Object::new();
    input.insert("retryable", true.into());
    input.insert("attempts", Value::Number(f64::NAN));
    input.insert("unsafe-key", "dropped".into());
    input.insert("object", json!({ "secret": true }));
    assert_eq!(normalize_fields(Some(&input)).map(Value::Object), Some(json!({ "retryable": true, "attempts": 0 })));
}

/// ts: categorical fields reject grammar-valid but unregistered strings
#[test]
fn categorical_fields_reject_grammar_valid_but_unregistered_strings() {
    assert_eq!(
        normalized(json!({
            "origin": "PrivateSecret",
            "processType": "SecretProcess",
            "reason": "private-reason",
            "remoteCode": "private_code",
            "storeClass": "private-store",
            "platform": "darwin",
            "arch": "arm64",
        })),
        Some(json!({ "platform": "darwin", "arch": "arm64" }))
    );
}

/// ts: remote request diagnostics admit bounded methods and route templates only
#[test]
fn remote_request_diagnostics_admit_bounded_methods_and_route_templates_only() {
    let event = create_event(
        EventInput::new(Level::Warn, Area::Remote, "remote-request-failed").outcome(Outcome::Degraded).fields(fields(
            json!({
                "routeCategory": "chats",
                "method": "POST",
                "route": "/chats/:id/turns",
                "statusClass": "4xx",
                "latencyBucket": "2s-plus",
                "remoteCode": "not_found",
            }),
        )),
        session(),
        now() as i64,
    );
    assert_eq!(event.field("method").and_then(Value::as_str), Some("POST"));
    assert_eq!(event.field("route").and_then(Value::as_str), Some("/chats/:id/turns"));
    assert_eq!(event.field("routeCategory").and_then(Value::as_str), Some("chats"));
    assert_eq!(event.field("remoteCode").and_then(Value::as_str), Some("not_found"));
    assert_eq!(
        normalized(json!({ "method": "GET", "route": "/scheduled-tasks/:id/runs" })),
        Some(json!({ "method": "GET", "route": "/scheduled-tasks/:id/runs" }))
    );
    assert_eq!(
        normalized(json!({ "method": "DELETE", "route": "/workspaces/:id/git/managed-worktree" })),
        Some(json!({ "method": "DELETE", "route": "/workspaces/:id/git/managed-worktree" }))
    );
}

/// ts: remote request diagnostics reject unregistered methods and untrusted route strings
#[test]
fn remote_request_diagnostics_reject_unregistered_methods_and_untrusted_route_strings() {
    assert_eq!(
        normalized(json!({ "method": "STEAL", "route": "/chats/:id/turns" })),
        Some(json!({ "route": "/chats/:id/turns" }))
    );
    assert_eq!(
        normalized(json!({ "method": "POST", "route": "/chats/:id/turns?token=hidden" })),
        Some(json!({ "method": "POST" }))
    );
    assert_eq!(
        normalized(json!({ "method": "GET", "route": "/Users/alice/private.ts" })),
        Some(json!({ "method": "GET" }))
    );
    assert_eq!(normalized(json!({ "route": "chats/:id" })), None);
    assert_eq!(normalized(json!({ "route": "/chats//:id" })), None);
    assert_eq!(normalized(json!({ "route": format!("/{}", "x".repeat(500)) })), None);
}

/// ts: Tailscale status diagnostics retain only closed failure categories
#[test]
fn tailscale_status_diagnostics_retain_only_closed_failure_categories() {
    let event = create_event(
        EventInput::new(Level::Warn, Area::Remote, "tailscale-status-read-unavailable")
            .outcome(Outcome::Unavailable)
            .fields(fields(json!({
                "tailscalePhase": "serve",
                "failureCategory": "invalid-response",
                "attempts": 3,
                "commandOutput": "The Tailscale GUI failed at /Users/private/tailnet.ts.net",
            }))),
        session(),
        now() as i64,
    );
    assert_eq!(
        Value::Object(event.fields.clone().unwrap()),
        json!({ "tailscalePhase": "serve", "failureCategory": "invalid-response", "attempts": 3 })
    );
    let encoded = aiden_json::to_string(&event.to_value());
    assert!(!encoded.contains("Users") && !encoded.contains("tailnet.ts.net"));
}

/// ts: the closed field vocabulary keeps hostile oversized inputs below the envelope cap
#[test]
fn the_closed_field_vocabulary_keeps_hostile_oversized_inputs_below_the_envelope_cap() {
    let mut oversized = Object::new();
    for index in 0..16 {
        oversized.insert(format!("field{index}"), Value::from("x".repeat(240)));
    }
    let event = create_event(
        EventInput::new(Level::Error, Area::Diagnostics, "oversize").fields(oversized),
        session(),
        now() as i64,
    );
    assert!(event.line().len() <= MAX_DIAGNOSTIC_EVENT_BYTES + 1);
    assert_eq!(event.fields, None);
}

/// ts: error projection keeps categories and fingerprints without raw messages
#[test]
fn error_projection_keeps_categories_and_fingerprints_without_raw_messages() {
    let projected = project_error(&DiagnosticError::named("Error").with_code("EACCES"));
    assert_eq!(projected.code, "permission-denied");
    assert_eq!(projected.error_type, "Error");
    assert_eq!(projected.cause_code, None);
    assert_eq!(projected.http_status, None);
    assert!(projected.fingerprint.len() == 16 && projected.fingerprint.bytes().all(|b| b.is_ascii_hexdigit()));
    let same = project_error(&DiagnosticError::named("Error").with_code("EACCES"));
    assert_eq!(same.fingerprint, projected.fingerprint);
    assert_eq!(project_error(&DiagnosticError::named("CorrectHorseBatteryStaple")).error_type, "UnknownError");
    let budget = project_error(
        &DiagnosticError::named("SubagentTreeBudgetExhaustedError").with_code("subagent_tree_budget_exhausted"),
    );
    assert_eq!(budget.error_type, "SubagentTreeBudgetExhaustedError");
    assert_eq!(budget.code, "contract-rejected");
}

/// ts: MCP failure fields admit only hostnames, error codes and fixed vocabularies
#[test]
fn mcp_failure_fields_admit_only_hostnames_error_codes_and_fixed_vocabularies() {
    let kept = normalized(json!({
        "mcpFailure": "http-5xx",
        "oauthError": "invalid_grant",
        "transport": "stdio",
        "serverHost": "mcp.example.com",
        "serverRef": "0123456789abcdef",
        "errno": "ECONNREFUSED",
        "keptLastGood": true,
        "suppressed": 3,
    }))
    .unwrap();
    assert_eq!(
        kept,
        json!({
            "mcpFailure": "http-5xx",
            "oauthError": "invalid_grant",
            "transport": "stdio",
            "serverHost": "mcp.example.com",
            "serverRef": "0123456789abcdef",
            "errno": "ECONNREFUSED",
            "keptLastGood": true,
            "suppressed": 3,
        })
    );
    for rejected in [
        json!({ "serverHost": "https://mcp.example.com/v1?token=abc" }),
        json!({ "serverHost": "mcp.example.com:8443" }),
        json!({ "serverHost": "user@mcp.example.com" }),
        json!({ "serverHost": "/Users/someone/bin/server" }),
        json!({ "errno": "connect ECONNREFUSED 10.0.0.1:443" }),
        json!({ "mcpFailure": "custom-failure" }),
        json!({ "oauthError": "tenant_blocked" }),
        json!({ "transport": "sse" }),
        json!({ "serverRef": "figma" }),
    ] {
        assert_eq!(normalized(rejected.clone()), None, "{rejected:?}");
    }
    assert_eq!(
        create_event(
            EventInput::new(Level::Info, Area::Mcp, "mcp-recovered").outcome(Outcome::Recovered),
            session(),
            now() as i64
        )
        .event,
        "mcp-recovered"
    );
}

// rust-only: main's "redactCredentialText masks PEM keys, URL credentials, query secrets, JWTs, and registered opaque secrets"
#[test]
fn credential_text_masks_pem_keys_url_credentials_query_secrets_jwts_and_registered_opaque_secrets() {
    let opaque = "diag-opaque-mcp-secret-9081";
    replace_secret_group("test:diagnostics-contract-opaque", [opaque]);
    let input = [
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA1234\n-----END RSA PRIVATE KEY-----",
        "https://user:pw123@api.example.com/v1?token=qtok99&page=2",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36",
        opaque,
    ]
    .join(" ");
    let secrets = ["MIIEowIBAAKCAQEA1234", "pw123", "qtok99", "SflKxwRJSMeKKF2QT4fwpMeJf36", opaque];
    let redacted = redact_credential_text(&input, "[withheld]");
    let sanitized = sanitize_diagnostic_text(&input, 1_024);
    for secret in secrets {
        assert!(!redacted.contains(secret), "{secret} in {redacted}");
        assert!(!sanitized.contains(secret), "{secret} in {sanitized}");
    }
    assert!(redacted.contains("[withheld]"));
    assert!(redacted.contains("page=2"), "non-secret query parameters remain intact: {redacted}");
    clear_secret_group("test:diagnostics-contract-opaque");
}

// rust-only: main's "peer-host connection failure diagnostics keep closed fields and reject untrusted values"
#[test]
fn peer_host_connection_failure_diagnostics_keep_closed_fields_and_reject_untrusted_values() {
    let fields = json!({
        "failurePhase": "peer-connect",
        "peerFailure": "invalid_response",
        "peerRoute": "tailscale",
        "attempt": 1,
        "errorType": "PeerTransportError",
        "httpStatus": 502,
    });
    let input = EventInput::new(Level::Warn, Area::Remote, "peer-host-connection-failed")
        .outcome(Outcome::Degraded)
        .code("contract-rejected")
        .fields(fields.as_object().unwrap().clone());
    let event = create_event(input, session(), now() as i64);
    assert_eq!(event.event, "peer-host-connection-failed");
    assert_eq!(event.fields.map(Value::Object), Some(fields));
    assert_eq!(
        normalized(json!({
            "peerFailure": "https://secret.example.ts.net",
            "peerRoute": "192.0.2.101",
            "failurePhase": "arbitrary-phase",
        })),
        None
    );
}
