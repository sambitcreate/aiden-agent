//! What a failed Bot provider call means for the person: a readable, scrubbed summary, the
//! settings that fix it, and whether the provider certainly charged nothing
//! (`main/services/bot-runtime/bot-error-summary.ts`).

use aiden_bots::issues::BOT_ISSUE_LIMIT_BODY_CHARS;
use aiden_compaction::is_context_overflow;
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason};
use aiden_shared::js::{is_js_whitespace, trim};
use aiden_shared::provider_failure::{
    FinalMessage, ProviderFailedTerminalOutcome, ProviderFailureCategory, ProviderFailureReason,
    provider_failure_diagnostic_fields, provider_failure_from_terminal_outcome,
};
use aiden_shared::redaction::{RedactOptions, redact_text};
use serde_json::Value;

/// Default bound of [`format_bot_provider_error`].
const SUMMARY_CHARS: usize = 200;
/// Longest reason an "unavailable" block shows.
const BLOCKED_REASON_CHARS: usize = 240;
/// A cause cut shorter than this says nothing, so the end of the pause message is cut instead.
const MIN_CAUSE_CHARS: usize = 24;
const PLACEHOLDER: &str = "[redacted]";

/// `BotProviderErrorCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotProviderErrorCategory {
    Authentication,
    Quota,
    RateLimit,
    ModelUnavailable,
    ContextWindow,
    InvalidRequest,
    Timeout,
    ServiceUnavailable,
    Network,
    Interrupted,
    Unknown,
}

impl BotProviderErrorCategory {
    /// The issue or notification title for this failure.
    pub fn issue_title(self) -> &'static str {
        match self {
            Self::Authentication => "Provider sign-in or API key failed",
            Self::Quota => "Provider quota or billing error",
            Self::ModelUnavailable => "Selected AI model is unavailable",
            Self::RateLimit => "Provider rate limit reached",
            Self::ContextWindow => "Message exceeded model context limit",
            Self::InvalidRequest => "Provider rejected the request",
            Self::Timeout => "Provider request timed out",
            Self::ServiceUnavailable => "AI provider is temporarily unavailable",
            Self::Network => "Could not reach AI provider",
            Self::Interrupted => "Reply was interrupted",
            Self::Unknown => "Reply failed",
        }
    }

    /// Where the person can fix this failure, if a setting can fix it.
    pub fn settings_section(self) -> Option<BotProviderErrorSettingsSection> {
        match self {
            Self::Authentication | Self::Quota => Some(BotProviderErrorSettingsSection::Providers),
            Self::ModelUnavailable => Some(BotProviderErrorSettingsSection::Model),
            _ => None,
        }
    }

    /// Rejections a provider makes before running the model.
    fn rejected_before_execution(self) -> bool {
        matches!(
            self,
            Self::Authentication
                | Self::Quota
                | Self::RateLimit
                | Self::ModelUnavailable
                | Self::ContextWindow
                | Self::InvalidRequest
        )
    }
}

/// `BotProviderErrorSettingsSection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotProviderErrorSettingsSection {
    Providers,
    Model,
}

impl BotProviderErrorSettingsSection {
    /// Every section, in the order their issues are resolved.
    pub const ALL: [Self; 2] = [Self::Providers, Self::Model];

    /// The `open_settings` section name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Providers => "providers",
            Self::Model => "model",
        }
    }
}

/// `BotProviderErrorClassification`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotProviderErrorClassification {
    pub category: BotProviderErrorCategory,
    /// True only for synchronous pre-execution rejections that produced no content or usage.
    pub unbilled_pre_execution: bool,
}

fn bound_code_points(text: &str, limit: usize) -> String {
    let trimmed = trim(text);
    if trimmed.chars().count() <= limit {
        return trimmed.to_owned();
    }
    if limit == 0 {
        return String::new();
    }
    let kept: String = trimmed.chars().take(limit - 1).collect();
    format!("{}…", kept.trim_end_matches(is_js_whitespace))
}

fn extract_json_message(raw: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let record = parsed.as_object()?;
    let error = record.get("error");
    [record.get("message"), record.get("detail"), error, error.and_then(|error| error.get("message"))]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(trim)
        .find(|candidate| !candidate.is_empty())
        .map(str::to_owned)
}

/// Splits `<status>: {...}` or `<status> - {...}` into the HTTP status and its JSON body.
fn status_prefixed_json(text: &str) -> Option<(&str, &str)> {
    let status = text.get(..3).filter(|status| status.bytes().all(|byte| byte.is_ascii_digit()))?;
    let rest = text[3..].trim_start_matches(is_js_whitespace).strip_prefix([':', '-'])?;
    let body = rest.trim_start_matches(is_js_whitespace);
    (body.starts_with('{') && body.ends_with('}')).then_some((status, body))
}

/// Turn a raw provider or runtime error into a concise, scrubbed line for Bot cards and
/// notifications (`formatBotProviderError`).
pub fn format_bot_provider_error(raw: &str, max_chars: Option<usize>) -> String {
    let trimmed = trim(raw);
    let unwrapped = if let Some((status, body)) = status_prefixed_json(trimmed) {
        extract_json_message(body)
            .map(|inner| if inner.starts_with(status) { inner } else { format!("{status}: {inner}") })
    } else if trimmed.starts_with('{') && trimmed.ends_with('}') {
        extract_json_message(trimmed)
    } else {
        None
    };
    let scrubbed = redact_text(
        unwrapped.as_deref().unwrap_or(trimmed),
        &RedactOptions {
            placeholder: PLACEHOLDER,
            preserve_auth_scheme: true,
            url_placeholder: Some(PLACEHOLDER),
            redact_urls: true,
            include_registered_secrets: true,
            ..RedactOptions::default()
        },
    );
    let collapsed = scrubbed.split(is_js_whitespace).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    bound_code_points(&collapsed, max_chars.unwrap_or(SUMMARY_CHARS))
}

/// Tell an unbilled rejection from an ambiguous failure, and say what can fix it
/// (`classifyBotProviderError`).
pub fn classify_bot_provider_error(message: &AssistantMessage) -> BotProviderErrorClassification {
    let error_message = message.error_message.as_deref().map(trim).filter(|text| !text.is_empty());
    let outcome = ProviderFailedTerminalOutcome {
        reason: if message.stop_reason == StopReason::Aborted {
            ProviderFailureReason::Interrupted
        } else {
            ProviderFailureReason::RequestFailed
        },
        attempts: 1.0,
        final_message: Some(FinalMessage {
            stop_reason: Some(message.stop_reason.as_str().to_owned()),
            error_message: error_message.map(str::to_owned),
        }),
    };
    let category = match provider_failure_from_terminal_outcome(&outcome).category {
        ProviderFailureCategory::InvalidRequest
            if provider_failure_diagnostic_fields(&outcome).provider_category == "model_unavailable" =>
        {
            BotProviderErrorCategory::ModelUnavailable
        }
        ProviderFailureCategory::InvalidRequest => BotProviderErrorCategory::InvalidRequest,
        ProviderFailureCategory::Authentication => BotProviderErrorCategory::Authentication,
        ProviderFailureCategory::Quota => BotProviderErrorCategory::Quota,
        ProviderFailureCategory::RateLimit => BotProviderErrorCategory::RateLimit,
        ProviderFailureCategory::ContextWindow => BotProviderErrorCategory::ContextWindow,
        ProviderFailureCategory::Timeout => BotProviderErrorCategory::Timeout,
        ProviderFailureCategory::ServiceUnavailable => BotProviderErrorCategory::ServiceUnavailable,
        ProviderFailureCategory::Network => BotProviderErrorCategory::Network,
        ProviderFailureCategory::Interrupted => BotProviderErrorCategory::Interrupted,
        // Many providers name no window: a bare `413`, or "prompt is too long". Shortening the chat
        // reads them the same way, and they ran no model.
        ProviderFailureCategory::Unknown if is_context_overflow(message, None) => {
            BotProviderErrorCategory::ContextWindow
        }
        ProviderFailureCategory::ContextManagement
        | ProviderFailureCategory::OutputLimit
        | ProviderFailureCategory::Unknown => BotProviderErrorCategory::Unknown,
    };
    let emitted_content = message.content.iter().any(|part| match part {
        Content::Text(text) => !trim(&text.text).is_empty(),
        Content::Thinking(thinking) => !trim(&thinking.thinking).is_empty(),
        Content::Image(_) | Content::ToolCall(_) => true,
    });
    let unbilled_pre_execution = message.stop_reason == StopReason::Error
        && error_message.is_some()
        && !emitted_content
        && !has_positive_usage(message)
        && category.rejected_before_execution();
    BotProviderErrorClassification { category, unbilled_pre_execution }
}

/// Whether the provider reported any tokens or cost at all.
pub fn has_positive_usage(message: &AssistantMessage) -> bool {
    let usage = &message.usage;
    [usage.input, usage.output, usage.cache_read, usage.cache_write, usage.cost.total]
        .into_iter()
        .any(|amount| amount.is_finite() && amount > 0.0)
}

/// Put the provider's failure in front of a pause message, so the person sees both what failed
/// and why the run waits (`composeBotBlockedMessage`). Bounded to an issue card's body.
pub fn compose_bot_blocked_message(base_message: &str, cause_message: Option<&str>) -> String {
    const SEPARATOR: &str = " — ";
    let max_chars = BOT_ISSUE_LIMIT_BODY_CHARS;
    let base = trim(base_message);
    let cause = cause_message.map(|cause| format_bot_provider_error(cause, Some(max_chars))).unwrap_or_default();
    if cause.is_empty() || base.to_lowercase().contains(&cause.to_lowercase()) {
        return bound_code_points(base, max_chars);
    }
    if base.is_empty() {
        return cause;
    }
    let taken = base.chars().count() + SEPARATOR.chars().count();
    let full = format!("{cause}{SEPARATOR}{base}");
    match max_chars.checked_sub(taken) {
        Some(room) if room >= cause.chars().count().min(MIN_CAUSE_CHARS) => {
            format!("{}{SEPARATOR}{base}", bound_code_points(&cause, room))
        }
        _ => bound_code_points(&full, max_chars),
    }
}

/// The reason an "unavailable" block shows, or `None` when there is nothing to show.
pub fn blocked_reason(raw: &str) -> Option<String> {
    Some(format_bot_provider_error(raw, Some(BLOCKED_REASON_CHARS))).filter(|reason| !reason.is_empty())
}
