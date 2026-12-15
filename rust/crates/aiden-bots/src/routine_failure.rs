//! Why a Bot routine run failed, in the closed vocabulary the healing features use:
//! `renderer/shared/bot-routine-failure.ts`.
//!
//! Precedence is authority, then session reason, then the provider category recovered from Pi's
//! detail text, then Pi's own reason code. Only redacted, bounded text is kept on the failure.

use std::sync::OnceLock;

use aiden_schedule::link_trigger;
use aiden_shared::provider_failure::{ProviderFailureCategory, provider_failure_from_legacy_pi_message};
use regex::Regex;
use serde_json::Value;

use crate::health::{BotRoutineFailure, BotRoutineFailureKind};
use crate::js_regex::js_regex;

/// `BOT_ROUTINE_FAILURE_DETAIL_CHARS`.
pub const BOT_ROUTINE_FAILURE_DETAIL_CHARS: usize = 500;
const FAILURE_CODE_CHARS: usize = 120;
const FAILURE_TOOL_NAME_CHARS: usize = 120;

/// What is known about a failed run.
#[derive(Debug, Clone, Copy, Default)]
pub struct BotRoutineFailureInput<'a> {
    /// Pi reason: `model_error`, `no_model`, `restart_limit`, `run_failed`, …
    pub reason: Option<&'a str>,
    /// Pi detail text (the provider's message).
    pub detail: Option<&'a str>,
    /// A `BOT_RUNTIME_AUTHORITY_FAILURE_MESSAGES` key.
    pub authority: Option<&'a str>,
    /// A `BotSessionErrorReason`.
    pub session_reason: Option<&'a str>,
}

/// `redactCredentialTokens` (`main/shared/redaction.ts`): private keys, authorization headers,
/// keyed assignments, then vendor tokens that identify themselves.
pub fn redact_credential_tokens(text: &str, placeholder: &str) -> String {
    static PATTERNS: OnceLock<[Regex; 3]> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            r"-----BEGIN [^-\n]+ PRIVATE KEY-----(?s:.)*?-----END [^-\n]+ PRIVATE KEY-----",
            r"\bauthorization\s*:\s*bearer\s*[:=]?\s*[^\s,;]+",
            r#"\b(?:api[_ -]?key|access[_ -]?token|password|secret)["']?\s*[:=]\s*[^\s,;]+"#,
        ]
        .map(|pattern| js_regex(pattern, true))
    });
    let mut current = text.to_owned();
    for pattern in patterns {
        current = pattern.replace_all(&current, regex::NoExpand(placeholder)).into_owned();
    }
    link_trigger::redact_credential_tokens(&current, placeholder)
}

fn bounded(text: &str, maximum: usize) -> String {
    text.chars().take(maximum).collect()
}

fn safe_detail(detail: Option<&str>) -> Option<String> {
    let trimmed = detail?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let kept = bounded(&redact_credential_tokens(trimmed, "[redacted]"), BOT_ROUTINE_FAILURE_DETAIL_CHARS);
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.to_owned())
}

/// The provider category inside Pi's detail text. The raw text is inspected only here.
fn provider_category(detail: Option<&str>) -> Option<ProviderFailureCategory> {
    let detail = detail.filter(|detail| !detail.is_empty())?;
    let message = aiden_json::Value::from(serde_json::json!({
        "role": "assistant", "stopReason": "error", "errorMessage": detail
    }));
    provider_failure_from_legacy_pi_message(&message).map(|failure| failure.category)
}

/// `classifyBotRoutineFailure`.
pub fn classify_bot_routine_failure(input: BotRoutineFailureInput<'_>) -> BotRoutineFailure {
    use BotRoutineFailureKind as Kind;
    let classified = |kind: Kind, code: &str| BotRoutineFailure {
        kind,
        code: code.to_owned(),
        detail: safe_detail(input.detail),
        tool_name: None,
    };
    // Authority failures the person can fix by reviewing the Bot's setup.
    if let Some(authority) = input.authority
        && matches!(
            authority,
            "model_changed"
                | "capability_changed"
                | "access_unavailable"
                | "provider_mismatch"
                | "managed_home_changed"
        )
    {
        return classified(Kind::AccessChanged, authority);
    }
    match input.session_reason {
        Some(reason @ "needs_model") => return classified(Kind::ModelSetup, reason),
        Some(reason @ "access_changed") => return classified(Kind::AccessChanged, reason),
        _ => {}
    }
    if let Some(category) = provider_category(input.detail) {
        // Categories without a kind of their own stay actionable through their code.
        let kind = match category {
            ProviderFailureCategory::Network
            | ProviderFailureCategory::Timeout
            | ProviderFailureCategory::ServiceUnavailable
            | ProviderFailureCategory::RateLimit
            | ProviderFailureCategory::Interrupted => Kind::Temporary,
            ProviderFailureCategory::Authentication => Kind::SignIn,
            ProviderFailureCategory::Quota => Kind::ModelSetup,
            _ => Kind::Other,
        };
        return classified(kind, category.as_str());
    }
    match input.reason.filter(|reason| !reason.is_empty()) {
        Some(reason @ "no_model") => classified(Kind::ModelSetup, reason),
        Some(reason @ "interrupted") => classified(Kind::Temporary, reason),
        Some(reason) => classified(Kind::Other, reason),
        None => classified(Kind::Other, "unknown"),
    }
}

/// Fail closed on a stored or IPC failure (`parseBotRoutineFailure`): an unknown kind or a missing
/// code drops it instead of reaching a healing decision.
pub fn parse_bot_routine_failure(value: &Value) -> Option<BotRoutineFailure> {
    let kind = serde_json::from_value(value.get("kind")?.clone()).ok()?;
    let code = value.get("code")?.as_str()?.trim();
    if code.is_empty() {
        return None;
    }
    let tool_name = value.get("toolName").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty());
    Some(BotRoutineFailure {
        kind,
        code: bounded(code, FAILURE_CODE_CHARS),
        detail: safe_detail(value.get("detail").and_then(Value::as_str)),
        tool_name: tool_name.map(|name| bounded(name, FAILURE_TOOL_NAME_CHARS)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn detail(text: &str) -> BotRoutineFailure {
        classify_bot_routine_failure(BotRoutineFailureInput {
            reason: Some("model_error"),
            detail: Some(text),
            ..Default::default()
        })
    }

    /// Rust-only: the cases of `renderer/shared/bot-routine-failure.test.ts`.
    #[test]
    fn failures_are_classified_like_the_ts_ones() {
        for text in [
            "503 Service Unavailable",
            "request timed out after 60s",
            "ECONNRESET while reading the response",
            "429 Too Many Requests",
        ] {
            assert_eq!(detail(text).kind, BotRoutineFailureKind::Temporary, "{text}");
        }
        let expired = detail("401 Unauthorized: token expired");
        assert_eq!((expired.kind, expired.code.as_str()), (BotRoutineFailureKind::SignIn, "authentication"));
        let quota = detail("insufficient_quota: billing required");
        assert_eq!((quota.kind, quota.code.as_str()), (BotRoutineFailureKind::ModelSetup, "quota"));
        let both = classify_bot_routine_failure(BotRoutineFailureInput {
            authority: Some("capability_changed"),
            detail: Some("503 Service Unavailable"),
            ..Default::default()
        });
        assert_eq!((both.kind, both.code.as_str()), (BotRoutineFailureKind::AccessChanged, "capability_changed"));
        let unknown = classify_bot_routine_failure(BotRoutineFailureInput::default());
        assert_eq!(serde_json::to_value(&unknown).unwrap(), json!({ "kind": "other", "code": "unknown" }));
    }

    /// Rust-only: nothing secret and nothing unbounded is kept.
    #[test]
    fn detail_is_redacted_and_bounded() {
        let secret = "sk-proj-AAAAAAAAAAAAAAAAAAAAAAAA";
        let kept = detail(&format!("401 Unauthorized: the key {secret} was rejected. {}", "Padding ".repeat(300)));
        let text = kept.detail.unwrap();
        assert!(!text.contains("sk-") && text.chars().count() <= BOT_ROUTINE_FAILURE_DETAIL_CHARS);
        for leak in [
            "Authorization: Bearer abc.def",
            "api_key=hunter2",
            "password: hunter2",
            "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----",
        ] {
            assert_eq!(redact_credential_tokens(leak, "[redacted]"), "[redacted]");
        }
    }

    /// Rust-only: a stored failure must carry a known kind and a code.
    #[test]
    fn stored_failures_fail_closed() {
        assert!(parse_bot_routine_failure(&json!({ "kind": "exploded", "code": "boom" })).is_none());
        assert!(parse_bot_routine_failure(&json!({ "kind": "other" })).is_none());
        assert!(parse_bot_routine_failure(&json!("temporary")).is_none());
        let parsed = parse_bot_routine_failure(
            &json!({ "kind": "tool_error", "code": "claim_check", "detail": "x".repeat(2_000), "toolName": "read" }),
        )
        .unwrap();
        assert_eq!(parsed.detail.unwrap().len(), BOT_ROUTINE_FAILURE_DETAIL_CHARS);
        assert_eq!(parsed.tool_name.as_deref(), Some("read"));
    }
}
