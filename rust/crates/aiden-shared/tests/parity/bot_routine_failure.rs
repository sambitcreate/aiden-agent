//! port-of: renderer/shared/bot-routine-failure.test.ts

use aiden_json::json;
use aiden_shared::bots::routine_failure::{
    BOT_ROUTINE_FAILURE_DETAIL_CHARS, BotRoutineFailure, BotRoutineFailureInput, BotRoutineFailureKind,
    classify_bot_routine_failure, parse_bot_routine_failure,
};

fn classify(input: BotRoutineFailureInput<'_>) -> BotRoutineFailure {
    classify_bot_routine_failure(input)
}

fn detail_failure(detail: &str) -> BotRoutineFailure {
    classify(BotRoutineFailureInput { reason: Some("model_error"), detail: Some(detail), ..Default::default() })
}

/// ts: classifies provider timeouts and overloads as temporary
#[test]
fn classifies_provider_timeouts_and_overloads_as_temporary() {
    for detail in [
        "503 Service Unavailable",
        "request timed out after 60s",
        "ECONNRESET while reading the response",
        "429 Too Many Requests",
    ] {
        let failure = detail_failure(detail);
        assert_eq!(failure.kind, BotRoutineFailureKind::Temporary, "{detail}");
    }
}

/// ts: classifies an expired token as sign_in
#[test]
fn classifies_an_expired_token_as_sign_in() {
    let failure = detail_failure("401 Unauthorized: token expired");
    assert_eq!(failure.kind, BotRoutineFailureKind::SignIn);
    assert_eq!(failure.code, "authentication");
}

/// ts: classifies authority drift as access_changed
#[test]
fn classifies_authority_drift_as_access_changed() {
    let failure = classify(BotRoutineFailureInput { authority: Some("model_changed"), ..Default::default() });
    assert_eq!(failure.kind, BotRoutineFailureKind::AccessChanged);
    assert_eq!(failure.code, "model_changed");

    // Precedence: the authority classification wins over a provider message.
    let both = classify(BotRoutineFailureInput {
        authority: Some("capability_changed"),
        detail: Some("503 Service Unavailable"),
        ..Default::default()
    });
    assert_eq!(both.kind, BotRoutineFailureKind::AccessChanged);
    assert_eq!(both.code, "capability_changed");
}

/// ts: classifies a missing model as model_setup
#[test]
fn classifies_a_missing_model_as_model_setup() {
    let failure = classify(BotRoutineFailureInput { session_reason: Some("needs_model"), ..Default::default() });
    assert_eq!(failure.kind, BotRoutineFailureKind::ModelSetup);
    assert_eq!(failure.code, "needs_model");

    // An exhausted account cannot run the routine either.
    let quota = detail_failure("insufficient_quota: billing required");
    assert_eq!(quota.kind, BotRoutineFailureKind::ModelSetup);
    assert_eq!(quota.code, "quota");
}

/// ts: bounds and redacts detail
#[test]
fn bounds_and_redacts_detail() {
    let secret = "sk-proj-AAAAAAAAAAAAAAAAAAAAAAAA";
    let detail = format!("401 Unauthorized: the key {secret} was rejected. {}", "Padding sentence. ".repeat(150));
    assert!(detail.chars().count() > 2_000);
    let failure = detail_failure(&detail);
    let kept = failure.detail.expect("the failure keeps a detail");
    assert!(kept.chars().count() <= BOT_ROUTINE_FAILURE_DETAIL_CHARS);
    assert!(!kept.contains(secret));
    assert!(!kept.contains("sk-"));
    assert_eq!(kept.chars().count(), BOT_ROUTINE_FAILURE_DETAIL_CHARS);
}

/// ts: falls back to other
#[test]
fn falls_back_to_other() {
    let failure = classify(BotRoutineFailureInput { reason: Some("restart_limit"), ..Default::default() });
    assert_eq!(failure.kind, BotRoutineFailureKind::Other);
    assert_eq!(failure.code, "restart_limit");
    assert_eq!(
        classify(BotRoutineFailureInput::default()),
        BotRoutineFailure { kind: BotRoutineFailureKind::Other, code: "unknown".into(), detail: None, tool_name: None }
    );
}

/// ts: a stored failure must carry a known kind
#[test]
fn a_stored_failure_must_carry_a_known_kind() {
    assert_eq!(
        parse_bot_routine_failure(&json!({"kind": "stalled", "code": "watchdog"})),
        Some(BotRoutineFailure {
            kind: BotRoutineFailureKind::Stalled,
            code: "watchdog".into(),
            detail: None,
            tool_name: None,
        })
    );
    assert_eq!(parse_bot_routine_failure(&json!({"kind": "exploded", "code": "boom"})), None);
    assert_eq!(parse_bot_routine_failure(&json!({"kind": "other"})), None);
    assert_eq!(parse_bot_routine_failure(&json!("temporary")), None);
    let parsed = parse_bot_routine_failure(&json!({
        "kind": "tool_error",
        "code": "claim_check",
        "detail": "x".repeat(2_000),
        "toolName": "read",
    }))
    .unwrap();
    assert_eq!(parsed.kind, BotRoutineFailureKind::ToolError);
    assert_eq!(parsed.code, "claim_check");
    let expected_detail = "x".repeat(BOT_ROUTINE_FAILURE_DETAIL_CHARS);
    assert_eq!(parsed.detail.as_deref(), Some(expected_detail.as_str()));
    assert_eq!(parsed.tool_name.as_deref(), Some("read"));
}
