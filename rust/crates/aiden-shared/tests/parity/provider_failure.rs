//! port-of: main/services/provider-failure.test.ts

use aiden_json::{Value, json, to_string};
use aiden_shared::provider_failure::{
    CompactionReason, DIAGNOSTIC_TRANSPORT_CAUSES, FinalMessage, ProviderFailedTerminalOutcome,
    ProviderFailureCategory, ProviderFailureReason as Reason, ProviderFailureV1, compaction_failure_log_metadata,
    parse_provider_failure_v1, provider_failure_chat_metadata, provider_failure_diagnostic_fields,
    provider_failure_from_legacy_pi_message, provider_failure_from_terminal_outcome, provider_failure_presentation,
};
use aiden_testkit::assert_json_eq;

const PRIVATE_CANARY: &str = "PRIVATE_PROVIDER_DETAIL_7dbfe9";

fn outcome(reason: Reason, attempts: f64, error_message: Option<String>) -> ProviderFailedTerminalOutcome {
    ProviderFailedTerminalOutcome {
        reason,
        attempts,
        final_message: error_message.map(|m| FinalMessage { stop_reason: None, error_message: Some(m) }),
    }
}

/// ts: main-only provider diagnostics distinguish model availability without persisting provider text
#[test]
fn main_only_provider_diagnostics_distinguish_model_availability_without_persisting_provider_text() {
    let base = outcome(
        Reason::RequestFailed,
        2.0,
        Some(format!(
            "404 model private-model not found {PRIVATE_CANARY} Bearer private-auth https://private-endpoint prompt=private-task"
        )),
    );
    let fields = provider_failure_diagnostic_fields(&base);
    assert_eq!(fields.provider_category, "model_unavailable");
    assert_eq!(fields.failure_phase, "provider-request");
    assert_eq!(fields.http_status, None);
    assert_eq!(provider_failure_from_terminal_outcome(&base).category, ProviderFailureCategory::InvalidRequest);
    let text = to_string(&fields.to_value());
    assert!(!text.contains("PRIVATE_PROVIDER") && !text.contains("private-"), "{text}");
    let changed = provider_failure_diagnostic_fields(&ProviderFailedTerminalOutcome {
        final_message: Some(FinalMessage {
            stop_reason: None,
            error_message: Some("model another-model not found".into()),
        }),
        ..base.clone()
    });
    assert_eq!(changed.fingerprint, fields.fingerprint);
    let invalid = provider_failure_diagnostic_fields(&ProviderFailedTerminalOutcome {
        final_message: Some(FinalMessage {
            stop_reason: None,
            error_message: Some("400 invalid_request private".into()),
        }),
        ..base.clone()
    });
    assert_eq!(invalid.provider_category, "invalid_request");
    assert_ne!(invalid.fingerprint, fields.fingerprint);
    let no_message = ProviderFailedTerminalOutcome { final_message: None, ..base.clone() };
    assert_eq!(provider_failure_diagnostic_fields(&no_message).provider_category, "unknown");
    let interrupted = ProviderFailedTerminalOutcome { reason: Reason::Interrupted, ..base.clone() };
    assert_eq!(provider_failure_diagnostic_fields(&interrupted).provider_category, "interrupted");
    let compaction = ProviderFailedTerminalOutcome { reason: Reason::CompactionFailed, ..base.clone() };
    assert_eq!(provider_failure_diagnostic_fields(&compaction).failure_phase, "provider-compaction");

    let connection = provider_failure_diagnostic_fields(&outcome(
        Reason::RequestFailed,
        2.0,
        Some(format!("Connection error. {PRIVATE_CANARY}")),
    ));
    assert_eq!(connection.provider_category, "network");
    assert_eq!(connection.transport_cause, Some("connection-error"));
    assert!(!to_string(&connection.to_value()).contains("PRIVATE_PROVIDER_DETAIL"));
    let hang_up = provider_failure_diagnostic_fields(&outcome(
        Reason::RequestFailed,
        1.0,
        Some(format!("socket hang up {PRIVATE_CANARY}")),
    ));
    assert_eq!(hang_up.provider_category, "network");
    assert_eq!(hang_up.transport_cause, Some("socket-closed"));
    let codex_limit = provider_failure_diagnostic_fields(&outcome(
        Reason::RequestFailed,
        1.0,
        Some(format!("Responses websocket connection limit reached {PRIVATE_CANARY}")),
    ));
    assert_eq!(codex_limit.provider_category, "network");
    assert_eq!(codex_limit.transport_cause, Some("websocket-closed"));
    // normalizeDiagnosticFields keeps a transport cause only when it is one of the closed values.
    assert!(codex_limit.transport_cause.is_some_and(|cause| DIAGNOSTIC_TRANSPORT_CAUSES.contains(&cause)));
}

fn classify(reason: Reason, error_message: Option<&str>, attempts: f64) -> ProviderFailureV1 {
    provider_failure_from_terminal_outcome(&ProviderFailedTerminalOutcome {
        reason,
        attempts,
        final_message: error_message
            .map(|m| FinalMessage { stop_reason: Some("error".into()), error_message: Some(m.to_owned()) }),
    })
}

/// ts: provider failures map to a closed privacy-safe category
#[test]
fn provider_failures_map_to_a_closed_privacy_safe_category() {
    use ProviderFailureCategory as C;
    let c = PRIVATE_CANARY;
    let cases: Vec<(Reason, String, C)> = vec![
        (Reason::RequestFailed, format!("Connection error. {c}"), C::Network),
        (Reason::RequestFailed, format!("request timed out {c}"), C::Timeout),
        // Codex closes its WebSocket after 60 minutes; a failure that outlasts the retries is a
        // dropped connection, not "unknown".
        (Reason::RequestFailed, format!("Responses websocket connection limit reached {c}"), C::Network),
        (Reason::RequestFailed, format!("websocket_connection_limit_reached {c}"), C::Network),
        (Reason::RequestFailed, format!("503 service unavailable {c}"), C::ServiceUnavailable),
        (Reason::RequestFailed, format!("503 model service unavailable {c}"), C::ServiceUnavailable),
        (Reason::RequestFailed, format!("404 model gemini-old is not found or unavailable {c}"), C::InvalidRequest),
        (Reason::RequestFailed, format!("429 rate limit {c}"), C::RateLimit),
        (
            Reason::RequestFailed,
            format!("You have hit your ChatGPT usage limit (plus plan). Try again in ~42 min. {c}"),
            C::RateLimit,
        ),
        (
            Reason::RequestFailed,
            "Claude is still at its usage limit, and Aiden stopped waiting for it a few minutes ago.".into(),
            C::RateLimit,
        ),
        (Reason::RequestFailed, format!("401 unauthorized {c}"), C::Authentication),
        (Reason::RequestFailed, format!("API key not valid. {c}"), C::Authentication),
        (Reason::RequestFailed, format!("insufficient_quota {c}"), C::Quota),
        (Reason::RequestFailed, format!("400 invalid_request {c}"), C::InvalidRequest),
        (Reason::RequestFailed, format!("maximum context length {c}"), C::ContextWindow),
        (Reason::ContextOverflow, c.into(), C::ContextWindow),
        (Reason::OutputLimit, c.into(), C::OutputLimit),
        (Reason::Interrupted, c.into(), C::Interrupted),
        (Reason::CompactionFailed, c.into(), C::ContextManagement),
        (Reason::RequestFailed, c.into(), C::Unknown),
    ];
    for (reason, message, expected) in cases {
        let failure = classify(reason, Some(&message), 1.0);
        assert_eq!(failure.category, expected, "{message}");
        assert!(!to_string(&failure.to_value()).contains(PRIVATE_CANARY));
    }
}

/// ts: legacy Pi terminals recover only closed failure metadata
#[test]
fn legacy_pi_terminals_recover_only_closed_failure_metadata() {
    let recovered = provider_failure_from_legacy_pi_message(&json!({
        "role": "assistant",
        "stopReason": "error",
        "errorMessage": format!("socket connection was closed {PRIVATE_CANARY}"),
    }));
    assert_json_eq(
        &recovered.unwrap().to_value(),
        &json!({"version": 1, "category": "network", "attempts": 0, "retryExhausted": false}),
    );
    assert_eq!(
        provider_failure_from_legacy_pi_message(&json!({"role": "assistant", "stopReason": "length"}))
            .map(|f| f.category),
        Some(ProviderFailureCategory::OutputLimit)
    );
    for error_message in ["The app cancelled the model operation.", "The local agent runtime failed."] {
        let value = json!({"role": "assistant", "stopReason": "aborted", "errorMessage": error_message});
        assert_eq!(provider_failure_from_legacy_pi_message(&value), None);
    }
    for stop_reason in ["error", "aborted"] {
        assert_eq!(
            provider_failure_from_legacy_pi_message(&json!({"role": "assistant", "stopReason": stop_reason})),
            None
        );
    }
}

/// ts: compaction log metadata drops raw provider text
#[test]
fn compaction_log_metadata_drops_raw_provider_text() {
    let metadata = compaction_failure_log_metadata(CompactionReason::Threshold, Some(PRIVATE_CANARY));
    assert_json_eq(&metadata, &json!({"reason": "threshold"}));
    assert!(!to_string(&metadata).contains(PRIVATE_CANARY));
}

/// ts: manual compaction logs only its closed reason
#[test]
fn manual_compaction_logs_only_its_closed_reason() {
    let message = format!("manual failure {PRIVATE_CANARY}");
    let metadata = compaction_failure_log_metadata(CompactionReason::Manual, Some(&message));
    assert_json_eq(&metadata, &json!({"reason": "manual"}));
    assert!(!to_string(&metadata).contains(PRIVATE_CANARY));
}

/// ts: terminal retry exhaustion and attempt count survive canonicalization
#[test]
fn terminal_retry_exhaustion_and_attempt_count_survive_canonicalization() {
    let metadata = provider_failure_chat_metadata(&ProviderFailedTerminalOutcome {
        reason: Reason::RequestFailed,
        attempts: 2.0,
        final_message: Some(FinalMessage {
            stop_reason: Some("error".into()),
            error_message: Some(format!("network error {PRIVATE_CANARY}")),
        }),
    });
    assert_json_eq(
        &metadata,
        &json!({"providerFailure": {"version": 1, "category": "network", "attempts": 2, "retryExhausted": true}}),
    );
    assert!(!to_string(&metadata).contains(PRIVATE_CANARY));
}

/// ts: persisted failure parsing drops unknown and malformed data
#[test]
fn persisted_failure_parsing_drops_unknown_and_malformed_data() {
    let parsed = parse_provider_failure_v1(Some(&json!({
        "version": 1, "category": "timeout", "attempts": 1, "retryExhausted": false, "rawError": PRIVATE_CANARY,
    })));
    assert_json_eq(
        &parsed.unwrap().to_value(),
        &json!({"version": 1, "category": "timeout", "attempts": 1, "retryExhausted": false}),
    );
    for invalid in [
        Value::Null,
        json!({"version": 2, "category": "network", "attempts": 1, "retryExhausted": false}),
        json!({"version": 1, "category": "private-provider-code", "attempts": 1, "retryExhausted": false}),
        json!({"version": 1, "category": "network", "attempts": -1, "retryExhausted": false}),
        json!({"version": 1, "category": "network", "attempts": 1, "retryExhausted": true}),
        json!({"version": 1, "category": "network", "attempts": 1, "retryExhausted": "yes"}),
    ] {
        assert_eq!(parse_provider_failure_v1(Some(&invalid)), None);
    }
}

/// ts: renderer presentation is fixed and content-free
#[test]
fn renderer_presentation_is_fixed_and_content_free() {
    let failure = classify(Reason::RequestFailed, Some(&format!("network error {PRIVATE_CANARY}")), 2.0);
    let presentation = provider_failure_presentation(&failure);
    assert_eq!(presentation.title, "Generation failed");
    assert!(presentation.description.to_lowercase().contains("after retrying"));
    assert!(!presentation.description.contains(PRIVATE_CANARY));
}

// rust-only: main's "ACP process_exit messages with stderr crash causes classify beyond unknown"
#[test]
fn an_external_agents_crash_is_classified_by_the_cause_in_its_message() {
    use ProviderFailureCategory as C;
    for (cause, expected) in [
        ("(code 1). Error: connect ECONNREFUSED 127.0.0.1:8080", C::Network),
        (
            "(code 1). Post \"[redacted]\": proxyconnect tcp: dial tcp 127.0.0.1:3128: connect: connection refused",
            C::Network,
        ),
        ("(code 1). Error: request timed out (ETIMEDOUT)", C::Timeout),
        ("(code 1). Error: 401 Unauthorized: authentication failed", C::Authentication),
        ("(code 2). fatal error: runtime: out of memory", C::Unknown),
    ] {
        let message = format!("The agent stopped unexpectedly {cause}");
        assert_eq!(classify(Reason::RequestFailed, Some(&message), 1.0).category, expected, "{message}");
    }
}
