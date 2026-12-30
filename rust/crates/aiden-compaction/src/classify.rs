//! pi-ai 1.10.0 `utils/overflow.js` and `utils/retry.js`: which provider errors are a context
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
        r"(?<![a-z0-9_])request_too_large(?![a-z0-9_])",
        r"decoded body exceeds \d+ bytes",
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
        // Google AI Ultra's monthly allowance, and a model its plan does not include (Pi 1.10.0).
        "reached (?:your monthly|today's) .*?(?:allowance|limit)",
        "Monthly Google AI Ultra allowance reached",
        "is not available on the Google AI Ultra plan",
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
        "admission ceiling",
        "rate.?limit",
        "too many requests",
        "^throttling error:",
        "rate increased too quickly",
        "(?<![a-z0-9])(?:429|500|502|503|504|520|524|525)(?![a-z0-9])",
        "service.?(?:is.?)?(?:temporarily.?)?unavailable",
        "provider.?(?:is.?)?temporarily.?unavailable",
        "server.?error",
        "internal.?error",
        "provider.?returned.?(?:an.?)?error",
        "\"type\"\\s*:\\s*\"api_error\"",
        "exceeded request buffer limit while retrying upstream",
        "unable to forward upstream",
        "upstream.?request.?failed",
        "upstream_stream_read_error",
        "stream was interrupted",
        "http/?2 stream failed",
        "upstream.?sse.?stream.?failed",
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
        "provider finish_reason: error",
        "provider stopped with: error",
        "provider stopped with: malformed_response",
        "returned an empty response",
        "stopped before completing the response",
        "stream disconnected before completion",
        "cut short after the reply had begun",
        "ended the response before it was complete",
        "connection to the provider was reset",
        "reported a failure while generating the response",
        "pending stream has been canceled",
        "retry delay",
        "you can retry your request",
        "try your request again",
        "please retry your request",
        "repeat the request later",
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

#[cfg(test)]
mod tests {
    use aiden_pi_ai::Model;

    use super::*;

    fn failed(text: &str) -> AssistantMessage {
        AssistantMessage {
            stop_reason: StopReason::Error,
            error_message: Some(text.to_owned()),
            ..AssistantMessage::pending(&Model::default(), 1.0)
        }
    }

    /// The provider errors Pi 1.7 and 1.8 learned to classify.
    #[test]
    fn pi_1_8_error_texts_are_classified() {
        for text in [r#"413 {"error":{"type":"request_too_large"}}"#, "Decoded body exceeds 33554432 bytes"] {
            assert!(is_context_overflow(&failed(text), None), "{text}");
        }
        // Only the whole word is an overflow.
        assert!(!is_context_overflow(&failed("image_request_too_large_for_plan"), None));
        for text in [
            "Throttling error: Too many tokens",
            "525 SSL handshake failed",
            r#"{"type":"error","error":{"type": "api_error","message":"Something broke"}}"#,
            "OpenRouter returned an empty response (native_finish_reason: MALFORMED_RESPONSE)",
            "Provider finish_reason: error (native_finish_reason: X)",
            "Google stream ended the response before it was complete",
        ] {
            assert!(is_retryable_assistant_error(&failed(text)), "{text}");
        }
        assert!(!is_retryable_assistant_error(&failed("400 invalid tool schema")));
        for text in [
            "429 You have reached your monthly Gemini allowance. rate limit exceeded",
            "429 rate limit exceeded: gemini-4-argon is not available on the Google AI Ultra plan",
        ] {
            assert!(!is_retryable_assistant_error(&failed(text)), "{text}");
        }
    }
}
