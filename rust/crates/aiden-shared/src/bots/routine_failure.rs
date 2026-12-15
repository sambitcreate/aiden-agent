//! Why a Bot routine run failed, in the closed vocabulary the healing features use:
//! `renderer/shared/bot-routine-failure.ts`.
//!
//! Precedence is authority, then session reason, then the provider category recovered from Pi's
//! detail text, then Pi's own reason code. Only redacted, bounded text is kept on the failure.

use aiden_json::Value;

use super::redaction::redact_credential_tokens;
use super::util::js_trim;
use crate::provider_failure::{ProviderFailureCategory, provider_failure_from_legacy_pi_message};

/// `BOT_ROUTINE_FAILURE_DETAIL_CHARS`.
pub const BOT_ROUTINE_FAILURE_DETAIL_CHARS: usize = 500;
const FAILURE_CODE_CHARS: usize = 120;
const FAILURE_TOOL_NAME_CHARS: usize = 120;

/// `BotRoutineFailureKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotRoutineFailureKind {
    /// `"temporary"`.
    Temporary,
    /// `"sign_in"`.
    SignIn,
    /// `"access_changed"`.
    AccessChanged,
    /// `"model_setup"`.
    ModelSetup,
    /// `"tool_error"`.
    ToolError,
    /// `"stalled"`.
    Stalled,
    /// `"other"`.
    Other,
}

impl BotRoutineFailureKind {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Temporary => "temporary",
            Self::SignIn => "sign_in",
            Self::AccessChanged => "access_changed",
            Self::ModelSetup => "model_setup",
            Self::ToolError => "tool_error",
            Self::Stalled => "stalled",
            Self::Other => "other",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "temporary" => Some(Self::Temporary),
            "sign_in" => Some(Self::SignIn),
            "access_changed" => Some(Self::AccessChanged),
            "model_setup" => Some(Self::ModelSetup),
            "tool_error" => Some(Self::ToolError),
            "stalled" => Some(Self::Stalled),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// `BotRoutineFailure`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineFailure {
    /// Group of the failure.
    pub kind: BotRoutineFailureKind,
    /// Stable cause inside the kind.
    pub code: String,
    /// Redacted provider text, at most 500 code points.
    pub detail: Option<String>,
    /// Tool name for a `tool_error`.
    pub tool_name: Option<String>,
}

impl BotRoutineFailure {
    /// The TS JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = aiden_json::Object::new();
        out.insert("kind", Value::from(self.kind.as_str()));
        out.insert("code", Value::from(self.code.as_str()));
        if let Some(detail) = &self.detail {
            out.insert("detail", Value::from(detail.as_str()));
        }
        if let Some(tool_name) = &self.tool_name {
            out.insert("toolName", Value::from(tool_name.as_str()));
        }
        Value::Object(out)
    }
}

/// The inputs of [`classify_bot_routine_failure`].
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

fn bounded_chars(text: &str, maximum: usize) -> String {
    text.chars().take(maximum).collect()
}

fn safe_detail(detail: Option<&str>) -> Option<String> {
    let trimmed = js_trim(detail?);
    if trimmed.is_empty() {
        return None;
    }
    let redacted = redact_credential_tokens(trimmed, "[redacted]");
    let kept = js_trim(&bounded_chars(&redacted, BOT_ROUTINE_FAILURE_DETAIL_CHARS)).to_owned();
    (!kept.is_empty()).then_some(kept)
}

fn provider_category(detail: Option<&str>) -> Option<ProviderFailureCategory> {
    let detail = detail.filter(|detail| !detail.is_empty())?;
    let message = aiden_json::json!({
        "role": "assistant",
        "stopReason": "error",
        "errorMessage": detail,
    });
    provider_failure_from_legacy_pi_message(&message).map(|failure| failure.category)
}

fn access_changed_authority(authority: &str) -> bool {
    matches!(
        authority,
        "model_changed" | "capability_changed" | "access_unavailable" | "provider_mismatch" | "managed_home_changed"
    )
}

/// `classifyBotRoutineFailure`.
pub fn classify_bot_routine_failure(input: BotRoutineFailureInput<'_>) -> BotRoutineFailure {
    use BotRoutineFailureKind as Kind;
    let detail = safe_detail(input.detail);
    let with_detail = |kind: Kind, code: &str| BotRoutineFailure {
        kind,
        code: code.to_owned(),
        detail: detail.clone(),
        tool_name: None,
    };

    if let Some(authority) = input.authority.filter(|authority| access_changed_authority(authority)) {
        return with_detail(Kind::AccessChanged, authority);
    }
    match input.session_reason {
        Some("needs_model") => return with_detail(Kind::ModelSetup, "needs_model"),
        Some("access_changed") => return with_detail(Kind::AccessChanged, "access_changed"),
        _ => {}
    }
    if let Some(category) = provider_category(input.detail) {
        // Categories without a kind of their own (context, output limit, invalid request) stay
        // actionable through their code.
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
        return with_detail(kind, category.as_str());
    }
    if let Some(reason) = input.reason {
        let kind = match reason {
            "no_model" => Kind::ModelSetup,
            "interrupted" => Kind::Temporary,
            _ => Kind::Other,
        };
        return with_detail(kind, reason);
    }
    with_detail(Kind::Other, "unknown")
}

/// `parseBotRoutineFailure`: fail closed on a stored or IPC failure.
pub fn parse_bot_routine_failure(value: &Value) -> Option<BotRoutineFailure> {
    let candidate = value.as_object()?;
    let kind = candidate.get("kind").and_then(Value::as_str).and_then(BotRoutineFailureKind::parse)?;
    let code = candidate.get("code").and_then(Value::as_str)?;
    if js_trim(code).is_empty() {
        return None;
    }
    let detail = candidate.get("detail").and_then(Value::as_str).and_then(|detail| safe_detail(Some(detail)));
    let tool_name = candidate
        .get("toolName")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|name| !name.is_empty())
        .map(|name| bounded_chars(name, FAILURE_TOOL_NAME_CHARS));
    Some(BotRoutineFailure { kind, code: bounded_chars(js_trim(code), FAILURE_CODE_CHARS), detail, tool_name })
}
