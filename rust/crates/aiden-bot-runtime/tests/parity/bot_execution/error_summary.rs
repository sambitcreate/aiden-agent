//! Bot provider error summaries (origin/main #1127, `bot-error-summary.test.ts`). That file is not on
//! this branch yet, so main's titles are not `/// ts:` lines.

use aiden_bot_runtime::bot_execution::error_summary::{
    BotProviderErrorCategory, BotProviderErrorSettingsSection, classify_bot_provider_error,
    compose_bot_blocked_message, format_bot_provider_error,
};
use aiden_bot_runtime::bot_execution_spending::{BotResponseOrigin, bot_execution_accountable_response};
use aiden_limits::spending_service::SPENDING_UNKNOWN_RESUME_MESSAGE;
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, Usage};
use aiden_shared::redaction::replace_secret_group;

const REJECTED_KEY: &str =
    r#"401: {"message":"Authentication Fails, Your api key: ****d974 is invalid","type":"authentication_error"}"#;

fn failure(error: &str) -> AssistantMessage {
    AssistantMessage {
        content: Vec::new(),
        api: "openai-completions".to_owned(),
        provider: "deepseek".to_owned(),
        model: "deepseek-flash".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Error,
        deferred: None,
        error_message: Some(error.to_owned()),
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 1.0,
        duration_ms: None,
    }
}

fn unbilled(message: &AssistantMessage) -> bool {
    classify_bot_provider_error(message).unbilled_pre_execution
}

/// main: formatBotProviderError unwraps HTTP-prefixed JSON and nested error messages cleanly
#[test]
fn format_unwraps_http_prefixed_json_and_nested_error_messages() {
    let cases = [
        (REJECTED_KEY, "401: Authentication Fails, Your api key: ****d974 is invalid"),
        (
            r#"500: {"error":{"message":"litellm.InternalServerError:\nConnection error."}}"#,
            "500: litellm.InternalServerError: Connection error.",
        ),
        (r#"{"message":"Model deepseek-v9 not found"}"#, "Model deepseek-v9 not found"),
        (r#"429 - {"error":"429 slow down"}"#, "429 slow down"),
        ("500: {not json}", "500: {not json}"),
        ("  \n ", ""),
    ];
    for (raw, expected) in cases {
        assert_eq!(format_bot_provider_error(raw, None), expected, "{raw}");
    }
    let long = format_bot_provider_error(&"é".repeat(300), None);
    assert_eq!(long.chars().count(), 200);
    assert!(long.ends_with('…'));
}

/// main: formatBotProviderError scrubs unmasked secret tokens while keeping masked suffixes
#[test]
fn format_scrubs_unmasked_secret_tokens_while_keeping_masked_suffixes() {
    assert_eq!(
        format_bot_provider_error("401: Invalid key sk-proj-abcdefghijklmnopqrstuvwxyz1234 and ****d974", None),
        "401: Invalid key [redacted] and ****d974"
    );
    assert_eq!(
        format_bot_provider_error("Bearer eyJhbGciOiJIUzI1NiJ9.abcdef123456 rejected", None),
        "Bearer [redacted] rejected"
    );
}

/// main: formatBotProviderError masks PEM keys, URL credentials, JWTs, and registered opaque secrets
#[test]
fn format_masks_pem_keys_url_credentials_jwts_and_registered_secrets() {
    const GROUP: &str = "test:bot-error-summary-opaque";
    const OPAQUE: &str = "custom-mcp-opaque-token-7741";
    replace_secret_group(GROUP, [OPAQUE]);
    let pem = format_bot_provider_error(
        "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQ==\n-----END PRIVATE KEY----- failed",
        None,
    );
    let url = format_bot_provider_error(
        &format!(
            "502: https://user:secretpass@mcp.example.com/v1?token=qs123 eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36 {OPAQUE}"
        ),
        Some(400),
    );
    replace_secret_group::<&str>(GROUP, []);
    assert!(pem.contains("[redacted]") && !pem.contains("MIIEvQIBADANBgkqhkiG9w0BAQ=="), "{pem}");
    for secret in ["secretpass", "qs123", "SflKxwRJSMeKKF2QT4fwpMeJf36", OPAQUE] {
        assert!(!url.contains(secret), "{url}");
    }
    assert!(url.contains("[redacted]"));
}

/// main: classifyBotProviderError distinguishes definite unbilled rejections from ambiguous failures
#[test]
fn classify_distinguishes_definite_unbilled_rejections_from_ambiguous_failures() {
    use BotProviderErrorCategory as C;
    let cases = [
        (REJECTED_KEY, C::Authentication, true),
        ("403: forbidden", C::Authentication, true),
        ("400: malformed request", C::InvalidRequest, true),
        ("404: The model deepseek-v9 does not exist", C::ModelUnavailable, true),
        ("429: Too many requests", C::RateLimit, true),
        ("429: insufficient_quota", C::Quota, true),
        ("400: maximum context length is 8192 tokens", C::ContextWindow, true),
        ("500: InternalServerError - Connection error.", C::ServiceUnavailable, false),
        ("ETIMEDOUT", C::Timeout, false),
        ("fetch failed", C::Network, false),
        ("something odd", C::Unknown, false),
        // An external agent's crash carries the cause from its error output (v0.75).
        ("The agent stopped unexpectedly (code 1). Error: connect ECONNREFUSED 127.0.0.1:3128", C::Network, false),
        ("The agent stopped unexpectedly (code 1). Error: request timed out", C::Timeout, false),
    ];
    for (error, category, free) in cases {
        let found = classify_bot_provider_error(&failure(error));
        assert_eq!((found.category, found.unbilled_pre_execution), (category, free), "{error}");
    }
    let expired = failure("The agent stopped unexpectedly (code 1). Error: 401 Unauthorized: token expired");
    assert_eq!(classify_bot_provider_error(&expired).category, C::Authentication);
    assert_eq!(C::Authentication.settings_section(), Some(BotProviderErrorSettingsSection::Providers));
    assert_eq!(C::ModelUnavailable.settings_section(), Some(BotProviderErrorSettingsSection::Model));
    assert_eq!(C::ServiceUnavailable.settings_section(), None);

    let mut aborted = failure("401: unauthorized");
    aborted.stop_reason = StopReason::Aborted;
    assert!(!unbilled(&aborted));
    let mut empty_text = failure("401: unauthorized");
    empty_text.content = vec![Content::text("")];
    assert!(unbilled(&empty_text));
    let mut partial = failure("401: unauthorized");
    partial.content = vec![Content::text("partial output")];
    assert!(!unbilled(&partial));
    let mut used = failure("401: unauthorized");
    used.usage.input = 12.0;
    assert!(!unbilled(&used));
}

/// main: botExecutionAccountableResponse settles fresh pre-execution rejections at $0 but keeps
/// deferred polls uncertain
#[test]
fn accountable_response_settles_fresh_rejections_at_zero_but_keeps_deferred_polls_uncertain() {
    let cost = |message: &AssistantMessage, origin| {
        bot_execution_accountable_response(message, origin).map(|known| known.usage.cost.total)
    };
    let rejected = failure(REJECTED_KEY);
    assert_eq!(cost(&rejected, BotResponseOrigin::Fresh), Some(0.0));
    assert_eq!(cost(&rejected, BotResponseOrigin::DeferredOrUnknown), None);
    assert_eq!(cost(&failure("500: InternalServerError"), BotResponseOrigin::Fresh), None);
    let mut nonsense = failure(REJECTED_KEY);
    nonsense.usage.cost.total = -1.0;
    assert_eq!(cost(&nonsense, BotResponseOrigin::Fresh), Some(0.0));
}

/// main: composeBotBlockedMessage preserves baseMessage alone and includes formatted provider error
/// within 280 chars
#[test]
fn compose_keeps_the_pause_message_and_leads_with_the_provider_error() {
    let base = SPENDING_UNKNOWN_RESUME_MESSAGE;
    assert_eq!(compose_bot_blocked_message(base, None), base);
    let raw = r#"500: {"message":"litellm.InternalServerError: OpenAIException - Connection error."}"#;
    let cause = "500: litellm.InternalServerError: OpenAIException - Connection error.";
    assert_eq!(compose_bot_blocked_message(base, Some(raw)), format!("{cause} — {base}"));

    let long = compose_bot_blocked_message(base, Some(&"overloaded".repeat(40)));
    assert_eq!(long.chars().count(), 280);
    assert!(long.ends_with(&format!("… — {base}")), "{long}");
}
