//! Provider error text: the OpenAI and Anthropic SDK `APIError` messages and pi's
//! `utils/error-body.js` composition.

use aiden_json::Value;

/// `MAX_PROVIDER_ERROR_BODY_CHARS`.
pub const MAX_PROVIDER_ERROR_BODY_CHARS: usize = 4000;

/// How a request failed before or while streaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestFailure {
    /// A non-2xx response and its body text.
    Http { status: u16, body: String },
    /// No response: the reason (connection refused, TLS, timeout).
    Connection(String),
    /// The body stream broke after the response started: what the chat shows and the retry rules read.
    Body(String),
    /// A local error thrown before sending (for example a missing API key).
    Local(String),
}

/// `truncateErrorText(text, maxChars)` over UTF-16 code units.
pub fn truncate_error_text(text: &str, max_chars: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_chars {
        return text.to_owned();
    }
    format!("{}... [truncated {} chars]", String::from_utf16_lossy(&units[..max_chars]), units.len() - max_chars)
}

fn sdk_message(status: u16, error: Option<&Value>, text_message: Option<&str>) -> String {
    let msg = match error {
        Some(err) => match err.get("message") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.to_string()),
            Some(m) if !m.is_null() && !matches!(m, Value::Bool(false)) && m.as_f64() != Some(0.0) => {
                Some(aiden_json::to_string(m))
            }
            _ => Some(aiden_json::to_string(err)),
        },
        None => text_message.filter(|t| !t.is_empty()).map(str::to_owned),
    };
    match msg {
        Some(m) => format!("{status} {m}"),
        None => format!("{status} status code (no body)"),
    }
}

/// What the OpenAI SDK makes of an HTTP error: `(error.message, error.error)` where `error.error`
/// is the body's `error` member, or the whole body of a provider that has none (`makeStatusError`).
pub fn openai_sdk_error(status: u16, body: &str) -> (String, Option<Value>) {
    match aiden_json::parse(body) {
        Ok(json) => {
            let whole = || (json.is_object() || json.as_array().is_some()).then(|| json.clone());
            let inner = json.get("error").filter(|e| !e.is_null()).cloned().or_else(whole);
            (sdk_message(status, inner.as_ref(), None), inner)
        }
        Err(_) => (sdk_message(status, None, Some(body)), None),
    }
}

/// What the Anthropic SDK makes of an HTTP error: the whole parsed body is `error.error`.
pub fn anthropic_sdk_error(status: u16, body: &str) -> String {
    match aiden_json::parse(body) {
        Ok(json) => sdk_message(status, Some(&json), None),
        Err(_) => sdk_message(status, None, Some(body)),
    }
}

/// `formatProviderError(normalizeProviderError(error), prefix)` for an OpenAI SDK HTTP error.
pub fn format_openai_http_error(status: u16, body: &str, prefix: Option<&str>) -> String {
    let (message, inner) = openai_sdk_error(status, body);
    let body = inner
        .filter(|e| e.as_object().is_some_and(|o| !o.is_empty()))
        .map(|e| aiden_json::to_string(&e))
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .map(|t| truncate_error_text(&t, MAX_PROVIDER_ERROR_BODY_CHARS));
    let carries = body.as_ref().is_none_or(|b| message.contains(b.as_str()));
    match (carries, body, prefix) {
        (true, _, Some(p)) => format!("{p} ({status}): {message}"),
        (true, _, None) => message,
        (false, Some(b), Some(p)) => format!("{p} ({status}): {b}"),
        (false, Some(b), None) => format!("{status}: {b}"),
        (false, None, _) => message,
    }
}

/// `withCauseDetail` for the SDKs' `APIConnectionError("Connection error.")`.
pub fn connection_error(detail: &str) -> String {
    if detail.is_empty() { "Connection error.".to_owned() } else { format!("Connection error.: {detail}") }
}
