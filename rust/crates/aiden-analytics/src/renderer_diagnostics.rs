//! `renderer/shared/diagnostics.ts` (the report contract) and
//! `main/services/renderer-diagnostic-{rate,report}.ts`: the closed renderer diagnostic kinds,
//! the bounded error details main may forward to analytics, the pure report parser, and the
//! main-owned per-document rate limiter.

use std::collections::HashMap;

use aiden_json::{JsString, Object, Value};

/// `RENDERER_DIAGNOSTIC_KINDS`.
pub const RENDERER_DIAGNOSTIC_KINDS: [&str; 6] =
    ["global-error", "unhandled-rejection", "react-uncaught", "react-caught", "react-recoverable", "route-error"];
/// `MAX_RENDERER_ERROR_NAME_LENGTH`.
pub const MAX_RENDERER_ERROR_NAME_LENGTH: usize = 128;
/// `MAX_RENDERER_ERROR_MESSAGE_LENGTH`.
pub const MAX_RENDERER_ERROR_MESSAGE_LENGTH: usize = 2_048;
/// `MAX_RENDERER_ERROR_STACK_LENGTH`.
pub const MAX_RENDERER_ERROR_STACK_LENGTH: usize = 8_192;
/// `RENDERER_CONTEXTS`.
pub const RENDERER_CONTEXTS: [&str; 4] = ["root", "router", "subtree", "window"];
/// `RENDERER_CRASH_KINDS`.
pub const RENDERER_CRASH_KINDS: [&str; 3] = ["global-error", "unhandled-rejection", "react-uncaught"];

/// `normalizeDiagnosticErrorType`.
pub fn normalize_diagnostic_error_type(value: &str) -> &'static str {
    crate::diagnostic_contract::normalize_error_type(value)
}

/// `quarantinedChatsNotice(count)`: the plain-language notice for chat files Aiden could not read.
pub fn quarantined_chats_notice(count: Option<f64>) -> Option<String> {
    let count = count.filter(|count| *count >= 1.0)?;
    let count = count as u64;
    Some(if count == 1 {
        "1 damaged chat file could not be opened. Aiden set it aside unchanged in the chats folder instead of deleting it."
            .to_owned()
    } else {
        format!(
            "{count} damaged chat files could not be opened. Aiden set them aside unchanged in the chats folder instead of deleting them."
        )
    })
}

/// `RendererErrorDetails`: raw and untrusted, for the analytics sanitizer only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RendererErrorDetails {
    /// `error.name`.
    pub name: Option<String>,
    /// `error.message`.
    pub message: Option<String>,
    /// `error.stack`.
    pub stack: Option<String>,
}

impl RendererErrorDetails {
    /// The details as JSON in TS key order (`name`, `message`, `stack`).
    pub fn to_value(&self) -> Object {
        let mut out = Object::new();
        if let Some(name) = &self.name {
            out.insert("name", Value::from(name.as_str()));
        }
        if let Some(message) = &self.message {
            out.insert("message", Value::from(message.as_str()));
        }
        if let Some(stack) = &self.stack {
            out.insert("stack", Value::from(stack.as_str()));
        }
        out
    }
}

/// `ParsedRendererReport`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedRendererReport {
    /// Only the content-free fields, which is all the journal ever sees.
    pub report: Object,
    /// Raw and untrusted: for the analytics sanitizer, never for disk or a log.
    pub error_details: Option<RendererErrorDetails>,
}

fn is_safe_integer(number: f64) -> bool {
    number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0
}

fn bounded(value: Option<&Value>, max_length: usize) -> Option<String> {
    let text = JsString::from(value?.as_str()?);
    if text.utf16_len() > max_length {
        Some(JsString::from_utf16(&text.to_utf16()[..max_length]).as_str().to_owned())
    } else {
        Some(text.as_str().to_owned())
    }
}

// A malformed `error` never rejects the report: the content-free part is what the journal has
// always recorded, so it stands alone.
fn parse_error_details(value: Option<&Value>) -> Option<RendererErrorDetails> {
    let record = value?.as_object()?;
    let details = RendererErrorDetails {
        name: bounded(record.get("name"), MAX_RENDERER_ERROR_NAME_LENGTH),
        message: bounded(record.get("message"), MAX_RENDERER_ERROR_MESSAGE_LENGTH),
        stack: bounded(record.get("stack"), MAX_RENDERER_ERROR_STACK_LENGTH),
    };
    (details != RendererErrorDetails::default()).then_some(details)
}

fn safe_reference(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("RD-") else {
        return false;
    };
    (8..=80).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `parseRendererReport`.
pub fn parse_renderer_report(value: &Value) -> Result<ParsedRendererReport, &'static str> {
    let Some(input) = value.as_object() else { return Err("Invalid renderer diagnostic report.") };
    let kind = input
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| RENDERER_DIAGNOSTIC_KINDS.contains(kind))
        .ok_or("Invalid renderer diagnostic kind.")?;
    let error_type = input
        .get("errorType")
        .and_then(Value::as_str)
        .filter(|error_type| normalize_diagnostic_error_type(error_type) == *error_type)
        .ok_or("Invalid renderer diagnostic error type.")?;
    let context = input
        .get("context")
        .and_then(Value::as_str)
        .filter(|context| RENDERER_CONTEXTS.contains(context))
        .ok_or("Invalid renderer diagnostic context.")?;
    let reference = input
        .get("referenceId")
        .and_then(Value::as_str)
        .filter(|reference| safe_reference(reference))
        .ok_or("Invalid renderer diagnostic reference.")?;
    let suppressed = match input.get("suppressed") {
        None => None,
        Some(value) => {
            let count = value.as_f64().filter(|count| is_safe_integer(*count) && (1.0..=10_000.0).contains(count));
            Some(count.ok_or("Invalid renderer diagnostic suppression count.")?)
        }
    };
    let mut report = Object::new();
    report.insert("kind", Value::from(kind));
    report.insert("errorType", Value::from(error_type));
    report.insert("context", Value::from(context));
    report.insert("referenceId", Value::from(reference));
    if let Some(count) = suppressed {
        report.insert("suppressed", Value::from(count));
    }
    // A suppression summary counts repeats of one sample and describes no error.
    let error_details = suppressed.is_none().then(|| parse_error_details(input.get("error"))).flatten();
    Ok(ParsedRendererReport { report, error_details })
}

#[derive(Debug, Clone)]
struct KeyState {
    sent: u32,
    aggregate_sent: bool,
}

#[derive(Debug, Clone)]
struct RateState {
    started_at: f64,
    total: u32,
    keys: HashMap<String, KeyState>,
}

/// `createRendererDiagnosticRateLimiter(windowMs, maxPerKey, maxPerWindow)`.
#[derive(Debug, Clone)]
pub struct RendererDiagnosticRateLimiter {
    window_ms: f64,
    max_per_key: u32,
    max_per_window: u32,
    states: HashMap<String, RateState>,
}

impl RendererDiagnosticRateLimiter {
    /// A limiter with the production defaults (`60_000`, `3`, `60`).
    pub fn new() -> Self {
        Self::with_limits(60_000.0, 3, 60)
    }

    /// A limiter with explicit limits.
    pub fn with_limits(window_ms: f64, max_per_key: u32, max_per_window: u32) -> Self {
        Self { window_ms, max_per_key, max_per_window, states: HashMap::new() }
    }

    /// `admit(documentId, report, now = Date.now())`.
    pub fn admit(&mut self, document_id: &str, report: &Object, now: f64) -> bool {
        let window_ms = self.window_ms;
        let state = self.states.entry(document_id.to_owned()).or_insert_with(|| RateState {
            started_at: now,
            total: 0,
            keys: HashMap::new(),
        });
        if now - state.started_at >= window_ms {
            *state = RateState { started_at: now, total: 0, keys: HashMap::new() };
        }
        if state.total >= self.max_per_window {
            return false;
        }
        let text = |key: &str| report.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let key = format!("{}:{}:{}", text("kind"), text("errorType"), text("context"));
        let suppressed = report.get("suppressed").and_then(Value::as_f64).is_some_and(|count| count != 0.0);
        let key_state = state.keys.entry(key).or_insert(KeyState { sent: 0, aggregate_sent: false });
        if suppressed {
            if key_state.aggregate_sent {
                return false;
            }
            key_state.aggregate_sent = true;
        } else {
            if key_state.sent >= self.max_per_key {
                return false;
            }
            key_state.sent += 1;
        }
        state.total += 1;
        true
    }

    /// `clear(documentId)`.
    pub fn clear(&mut self, document_id: &str) {
        self.states.remove(document_id);
    }
}

impl Default for RendererDiagnosticRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}
