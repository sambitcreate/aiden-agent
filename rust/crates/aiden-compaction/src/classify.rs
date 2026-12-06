//! pi-ai 1.6.0 `utils/overflow.js` and `utils/retry.js`: which provider errors are a context
//! overflow and which are worth retrying.

use std::sync::LazyLock;

use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, StopReason};
use fancy_regex::Regex;

fn compile(patterns: &[&str]) -> Vec<Regex> {
    patterns.iter().filter_map(|p| Regex::new(&format!("(?i){p}")).ok()).collect()
}

static OVERFLOW_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    compile(&[
        r"prompt (?:is )?too long",
        r"prompt exceeds max length",
        r"request_too_large",
        r"input is too long for requested model",
        r"exceeds the context window",
        r"exceeds (?:the )?(?:model'?s )?maximum context length(?: of [\d,]+ tokens?|\s*\([\d,]+\))",
        r"context window exceeded",
        r"input token count.*exceeds the maximum",
        r"maximum prompt length is \d+",
        r"reduce the length of the messages",
        r"maximum context length is \d+ tokens",
        r"exceeds (?:the )?maximum allowed input length of [\d,]+ tokens?",
        r"input \(\d+ tokens\) is longer than the model'?s context length \(\d+ tokens\)",
        r"exceeds the limit of \d+",
        r"exceeds the available context size",
        r"greater than the context length",
        r"context window exceeds limit",
        r"exceeded model token limit",
        r"too large for model with \d+ maximum context length",
        r"prompt has [\d,]+ tokens?, but the configured context size is [\d,]+ tokens?",
        r"model_context_window_exceeded",
        r"prompt too long; exceeded (?:max )?context length",
        r"range of input length should be",
        r"context[_ ]length[_ ]exceeded",
        r"too many tokens",
        r"token limit exceeded",
        r"^(?:[\w -]+ API error \(413\):|413(?:\s|:|$))",
    ])
});

static CEREBRAS_BODYLESS_OVERFLOW: LazyLock<Vec<Regex>> =
    LazyLock::new(|| compile(&[r"^4(?:00|13)\s*(?:status code)?\s*\(no body\)"]));

static NON_OVERFLOW_PATTERNS: LazyLock<Vec<Regex>> =
    LazyLock::new(|| compile(&[r"^(Throttling error|Service unavailable):", r"rate limit", r"too many requests"]));

static NON_RETRYABLE_LIMIT: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    compile(&[&[
        "GoUsageLimitError",
        "FreeUsageLimitError",
        "Monthly usage limit reached",
        "available balance",
        "insufficient_quota",
        "out of budget",
        "quota exceeded",
        "billing",
        "subscription_sharing_usage_limit_exceeded",
        "subscription_sharing_workplace_individual_usage_limit_exceeded",
        "\"code\"\\s*:\\s*\"?1308(?![0-9])",
    ]
    .join("|")])
});

static RETRYABLE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    compile(&[&[
        "overloaded",
        "server_busy",
        "servers are currently busy",
        "currently experiencing high demand",
        "model is at capacity",
        "rate.?limit",
        "too many requests",
        "(?<![a-z0-9])(?:429|500|502|503|504|520|524)(?![a-z0-9])",
        "service.?(?:is.?)?(?:temporarily.?)?unavailable",
        "server.?error",
        "internal.?error",
        "provider.?returned.?(?:an.?)?error",
        "exceeded request buffer limit while retrying upstream",
        "unable to forward upstream",
        "upstream.?request.?failed",
        "upstream_stream_read_error",
        "stream was interrupted",
        "http/?2 stream failed",
        "network.?error",
        "connection.?error",
        "connection.?refused",
        "connection.?lost",
        "connection.?closed",
        "other side closed",
        "fetch failed",
        "request to \\S+ failed, reason:",
        "getaddrinfo",
        "(?<![a-z0-9_])(?:ECONNRESET|ECONNABORTED|ECONNREFUSED|ETIMEDOUT|EPIPE)(?![a-z0-9_])",
        "connection reset by peer",
        "ENOTFOUND",
        "EAI_AGAIN",
        "upstream.?connect",
        "reset before headers",
        "socket hang up",
        "socket connection was closed",
        "timed? out",
        "timeout",
        "terminated",
        "websocket.?closed",
        "websocket.?error",
        "websocket.?connection.?limit.?reached",
        "ended without",
        "stream ended before message_stop",
        "stream ended before a terminal response event",
        "http2 request did not get a response",
        "stream disconnected before completion",
        "cut short after the reply had begun",
        "pending stream has been canceled",
        "retry delay",
        "you can retry your request",
        "try your request again",
        "please retry your request",
        "ResourceExhausted",
        "subscription_sharing_usage_unavailable",
        "subscription_sharing_user_unavailable",
    ]
    .join("|")])
});

fn any(patterns: &[Regex], text: &str) -> bool {
    patterns.iter().any(|p| p.is_match(text).unwrap_or(false))
}

/// `isContextOverflow(message, contextWindow)`.
pub fn is_context_overflow(message: &AssistantMessage, context_window: Option<f64>) -> bool {
    if message.stop_reason == StopReason::Error
        && let Some(error) = message.error_message.as_deref()
        && !error.is_empty()
        && !any(&NON_OVERFLOW_PATTERNS, error)
        && (any(&OVERFLOW_PATTERNS, error)
            || (message.provider == "cerebras" && any(&CEREBRAS_BODYLESS_OVERFLOW, error)))
    {
        return true;
    }
    let Some(window) = context_window.filter(|w| *w > 0.0) else { return false };
    let input = message.usage.input + message.usage.cache_read;
    (message.stop_reason == StopReason::Stop && input > window)
        || (message.stop_reason == StopReason::Length && message.usage.output == 0.0 && input >= window * 0.99)
}

const USAGE_LIMIT_FAILURE_DIAGNOSTIC: &str = "aidenUsageLimitFailure";

/// Mark an assistant reply as a usage-limit failure that the wait gate already gave up on, so
/// compaction checks never enter provider retry for it.
pub fn mark_usage_limit_failure(message: &mut AssistantMessage) {
    let mut marker = Object::new();
    marker.insert(USAGE_LIMIT_FAILURE_DIAGNOSTIC, Value::Bool(true));
    message.diagnostics.get_or_insert_with(Vec::new).push(Value::Object(marker));
}

/// `isUsageLimitFailure`: only the marker counts, exactly as in `usage-limit-core.ts`.
fn has_usage_limit_give_up_marker(message: &AssistantMessage) -> bool {
    message
        .diagnostics
        .as_ref()
        .is_some_and(|items| items.iter().any(|v| v.get(USAGE_LIMIT_FAILURE_DIAGNOSTIC) == Some(&Value::Bool(true))))
}

/// A provider usage or billing limit (never retried).
pub fn is_usage_limit_error(message: &AssistantMessage) -> bool {
    has_usage_limit_give_up_marker(message)
        || message.error_message.as_deref().is_some_and(|e| any(&NON_RETRYABLE_LIMIT, e))
}

/// `isRetryableAssistantError(message)`.
pub fn is_retryable_assistant_error(message: &AssistantMessage) -> bool {
    if message.stop_reason != StopReason::Error {
        return false;
    }
    let Some(error) = message.error_message.as_deref().filter(|e| !e.is_empty()) else { return false };
    !any(&NON_RETRYABLE_LIMIT, error) && any(&RETRYABLE, error)
}
