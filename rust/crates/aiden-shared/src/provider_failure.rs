//! Provider failures: the renderer-safe `ProviderFailureV1` contract
//! (`renderer/shared/provider-failure.ts`) and the main-process classification
//! (`main/services/provider-failure.ts`). Provider-authored text is inspected only to pick a
//! closed category and is never returned, stored or logged.

use std::sync::LazyLock;

use aiden_json::{Object, Value};
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::js::is_safe_integer;

/// `PROVIDER_FAILURE_VERSION`.
pub const PROVIDER_FAILURE_VERSION: u8 = 1;
/// `MAX_PROVIDER_FAILURE_ATTEMPTS`.
pub const MAX_PROVIDER_FAILURE_ATTEMPTS: u32 = 16;

/// `ProviderFailureCategoryV1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderFailureCategory {
    /// `network`.
    Network,
    /// `timeout`.
    Timeout,
    /// `service_unavailable`.
    ServiceUnavailable,
    /// `rate_limit`.
    RateLimit,
    /// `authentication`.
    Authentication,
    /// `quota`.
    Quota,
    /// `invalid_request`.
    InvalidRequest,
    /// `context_window`.
    ContextWindow,
    /// `output_limit`.
    OutputLimit,
    /// `interrupted`.
    Interrupted,
    /// `context_management`.
    ContextManagement,
    /// `unknown`.
    Unknown,
}

/// `PROVIDER_FAILURE_CATEGORIES`, in TS order.
pub const PROVIDER_FAILURE_CATEGORIES: [ProviderFailureCategory; 12] = [
    ProviderFailureCategory::Network,
    ProviderFailureCategory::Timeout,
    ProviderFailureCategory::ServiceUnavailable,
    ProviderFailureCategory::RateLimit,
    ProviderFailureCategory::Authentication,
    ProviderFailureCategory::Quota,
    ProviderFailureCategory::InvalidRequest,
    ProviderFailureCategory::ContextWindow,
    ProviderFailureCategory::OutputLimit,
    ProviderFailureCategory::Interrupted,
    ProviderFailureCategory::ContextManagement,
    ProviderFailureCategory::Unknown,
];

impl ProviderFailureCategory {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::ServiceUnavailable => "service_unavailable",
            Self::RateLimit => "rate_limit",
            Self::Authentication => "authentication",
            Self::Quota => "quota",
            Self::InvalidRequest => "invalid_request",
            Self::ContextWindow => "context_window",
            Self::OutputLimit => "output_limit",
            Self::Interrupted => "interrupted",
            Self::ContextManagement => "context_management",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        PROVIDER_FAILURE_CATEGORIES.into_iter().find(|c| c.as_str() == value)
    }
}

/// `ProviderFailureV1`: closed, renderer-safe terminal failure metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderFailureV1 {
    /// Closed category.
    pub category: ProviderFailureCategory,
    /// Attempts, `0..=16`; 0 means unknown (legacy).
    pub attempts: u32,
    /// `attempts > 1`.
    pub retry_exhausted: bool,
    /// The provider refused the pictures of the person's message. Not in main, whose reader drops keys
    /// it does not know and shows the category.
    pub pictures_refused: bool,
}

impl ProviderFailureV1 {
    /// The persisted JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", Value::Number(f64::from(PROVIDER_FAILURE_VERSION)));
        out.insert("category", Value::from(self.category.as_str()));
        out.insert("attempts", Value::Number(f64::from(self.attempts)));
        out.insert("retryExhausted", Value::Bool(self.retry_exhausted));
        if self.pictures_refused {
            out.insert("picturesRefused", Value::Bool(true));
        }
        Value::Object(out)
    }
}

/// `parseProviderFailureV1`: fail closed when data does not match the closed schema; unknown
/// keys are dropped.
pub fn parse_provider_failure_v1(value: Option<&Value>) -> Option<ProviderFailureV1> {
    let candidate = value?.as_object()?;
    if candidate.get("version")?.as_f64()? != f64::from(PROVIDER_FAILURE_VERSION) {
        return None;
    }
    let category = ProviderFailureCategory::parse(candidate.get("category")?.as_str()?)?;
    let attempts = candidate.get("attempts")?.as_f64()?;
    if !is_safe_integer(attempts) || attempts < 0.0 || attempts > f64::from(MAX_PROVIDER_FAILURE_ATTEMPTS) {
        return None;
    }
    let retry_exhausted = candidate.get("retryExhausted")?.as_bool()?;
    if retry_exhausted != (attempts > 1.0) {
        return None;
    }
    let pictures_refused = candidate.get("picturesRefused").and_then(Value::as_bool).unwrap_or(false);
    Some(ProviderFailureV1 { category, attempts: attempts as u32, retry_exhausted, pictures_refused })
}

/// `ProviderFailurePresentation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderFailurePresentation {
    /// Card title.
    pub title: &'static str,
    /// Fixed description.
    pub description: &'static str,
}

/// What the person reads when the provider refused the pictures of their message.
pub const PICTURES_REFUSED: &str =
    "The model provider refused the pictures in this message as too many or too large. Send fewer or smaller pictures.";

/// `providerFailurePresentation`: fixed copy, never interpolated.
pub fn provider_failure_presentation(failure: &ProviderFailureV1) -> ProviderFailurePresentation {
    use ProviderFailureCategory as C;
    if failure.pictures_refused {
        return ProviderFailurePresentation { title: "Generation failed", description: PICTURES_REFUSED };
    }
    let retried = if failure.retry_exhausted {
        match failure.category {
            C::Network => Some(
                "Aiden still couldn\u{2019}t reach the model provider after retrying. Check the connection and try again.",
            ),
            C::Timeout => Some("The model provider still did not respond in time after retrying. Try again."),
            C::ServiceUnavailable => Some("The model provider remained unavailable after retrying. Try again later."),
            _ => None,
        }
    } else {
        None
    };
    let description = retried.unwrap_or(match failure.category {
        C::Network => "Aiden couldn\u{2019}t reach the model provider. Check the connection and try again.",
        C::Timeout => "The model provider did not respond in time. Try again.",
        C::ServiceUnavailable => "The model provider is unavailable. Try again later.",
        C::RateLimit => "The model provider is receiving too many requests. Wait a moment and try again.",
        C::Authentication => {
            "The model provider rejected the current authentication. Review the connection in Settings."
        }
        C::Quota => "The model provider reported that this account has no available quota.",
        C::InvalidRequest => {
            "The model provider could not accept this request. Review the selected model and provider settings."
        }
        C::ContextWindow => "This conversation exceeded the model\u{2019}s context window.",
        C::OutputLimit => "The model reached its output limit. Any partial response above was saved.",
        C::Interrupted => "The model response was interrupted before it completed.",
        C::ContextManagement => "Aiden could not safely reduce this conversation\u{2019}s context.",
        C::Unknown => "The model provider could not complete this response.",
    });
    ProviderFailurePresentation { title: "Generation failed", description }
}

/// `ProviderFailureAction`: the one next step a failure card offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderFailureAction {
    /// `try_again`.
    TryAgain,
    /// `open_providers`.
    OpenProviders,
    /// `continue`.
    Continue,
    /// `compact`.
    Compact,
}

impl ProviderFailureAction {
    /// `PROVIDER_FAILURE_ACTION_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Self::TryAgain => "Try again",
            Self::OpenProviders => "Open Providers",
            Self::Continue => "Continue",
            Self::Compact => "Compact and try again",
        }
    }

    /// `PROVIDER_FAILURE_FOLLOW_UPS`: the visible follow-up turn the action sends.
    pub fn follow_up(self) -> Option<&'static str> {
        match self {
            Self::TryAgain => Some("Try that again."),
            Self::Continue => Some("Continue from where you stopped."),
            Self::OpenProviders | Self::Compact => None,
        }
    }
}

/// `providerFailureAction`.
pub fn provider_failure_action(failure: &ProviderFailureV1) -> ProviderFailureAction {
    use ProviderFailureCategory as C;
    match failure.category {
        C::Network | C::Timeout | C::ServiceUnavailable | C::RateLimit | C::Interrupted | C::Unknown => {
            ProviderFailureAction::TryAgain
        }
        C::Authentication | C::Quota | C::InvalidRequest => ProviderFailureAction::OpenProviders,
        C::OutputLimit => ProviderFailureAction::Continue,
        C::ContextWindow | C::ContextManagement => ProviderFailureAction::Compact,
    }
}

// ---- main/services/provider-failure.ts ----

/// `ProviderFailureReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderFailureReason {
    /// `request-failed`.
    RequestFailed,
    /// `context-overflow`.
    ContextOverflow,
    /// `compaction-failed`.
    CompactionFailed,
    /// `output-limit`.
    OutputLimit,
    /// `interrupted`.
    Interrupted,
}

/// `finalMessage` of a terminal outcome.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FinalMessage {
    /// Pi stop reason.
    pub stop_reason: Option<String>,
    /// Provider error text (classification only).
    pub error_message: Option<String>,
}

/// `ProviderFailedTerminalOutcome`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderFailedTerminalOutcome {
    /// Why it failed.
    pub reason: ProviderFailureReason,
    /// Attempts as Pi reported them.
    pub attempts: f64,
    /// The final assistant message, if any.
    pub final_message: Option<FinalMessage>,
}

// JS `/iu` regexes. `\b` is ASCII in JavaScript, so `(?-u:\b)`; `.` excludes JS line terminators.
fn re(pattern: &str) -> Option<Regex> {
    Regex::new(&format!("(?i){}", pattern.replace(r"\b", r"(?-u:\b)"))).ok()
}

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Option<Regex>> = LazyLock::new(|| re($re));
    };
}

pattern!(
    AUTHENTICATION,
    r"(?:\b40[13]\b|unauthori[sz]ed|forbidden|authentication (?:failed|required|error)|invalid[_ -]?(?:api[_ -]?)?key|api[_ -]?key (?:is )?not valid|incorrect (?:api[_ -]?)?key|invalid_grant|token (?:expired|invalid))"
);
pattern!(
    QUOTA,
    r"(?:insufficient[_ -]?quota|quota (?:exceeded|exhausted)|billing (?:limit|issue|required)|credit(?:s)? (?:exhausted|balance))"
);
pattern!(
    RATE_LIMIT,
    r"(?:\b429\b|rate[_ -]?limit|usage[_ ]limit|too many requests|requests? per (?:minute|second|day))"
);
pattern!(TIMEOUT, r"(?:\bETIMEDOUT\b|timed? out|timeout|deadline[_ -]?exceeded|headers timeout)");
pattern!(
    SERVICE_UNAVAILABLE,
    r"(?:\b50[0234]\b|service unavailable|temporarily unavailable|bad gateway|gateway timeout|overloaded)"
);
pattern!(
    MODEL_UNAVAILABLE,
    r"(?:(?:model|models)[^\r\n]{0,120}(?:not found|does not exist|unknown|unavailable|not available|no longer available|shut down|retired|deprecated)|(?:not found|unavailable|not available)[^\r\n]{0,120}(?:model|models))"
);
pattern!(
    NETWORK,
    r"(?:\bE(?:CONNRESET|CONNREFUSED|HOSTUNREACH|NETUNREACH|NETDOWN|PIPE|AI_AGAIN|NOTFOUND)\b|network error|fetch failed|getaddrinfo|upstream connect|reset before headers|other side closed|connection (?:closed|error|failed|lost|refused|reset)|socket (?:connection (?:was )?closed|closed|hang up)|websocket[_ -]?(?:closed|error|connection[_ -]?limit[_ -]?reached))"
);
pattern!(
    CONTEXT_WINDOW,
    r"(?:context (?:window|length)|maximum context|too many (?:input )?tokens|request (?:is )?too large)"
);
pattern!(
    INVALID_REQUEST,
    r"(?:\b400\b|invalid[_ -]?request|malformed request|unprocessable (?:request|entity)|unsupported parameter)"
);
pattern!(CAUSE_DNS, r"\b(?:EAI_AGAIN|ENOTFOUND)\b|\bgetaddrinfo\b");
pattern!(CAUSE_RESET, r"\bECONNRESET\b|connection reset");
pattern!(CAUSE_REFUSED, r"\bECONNREFUSED\b|connection refused");
pattern!(CAUSE_WEBSOCKET, r"websocket[_ -]?(?:closed|error|connection[_ -]?limit[_ -]?reached)");
pattern!(CAUSE_SOCKET, r"socket[^\n\r\u{2028}\u{2029}]{0,30}closed|socket hang up|other side closed");
pattern!(CAUSE_FETCH, r"\bfetch failed\b");
pattern!(CAUSE_CONNECTION, r"\bconnection error\b");

fn test(pattern: &LazyLock<Option<Regex>>, message: &str) -> bool {
    pattern.as_ref().is_some_and(|re| re.is_match(message))
}

/// What a log may say about a provider's error text: its category and HTTP status. Main's log keeps
/// a classification too, never the message, which can repeat the key a gateway refused.
pub fn provider_error_log_label(message: &str) -> String {
    static STATUS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?-u:\b)([45]\d\d)(?-u:\b)").ok());
    let category = request_failure_category(message).as_str();
    match STATUS.as_ref().and_then(|re| re.captures(message)) {
        Some(status) => format!("{category}, HTTP {}", &status[1]),
        None => category.to_owned(),
    }
}

fn request_failure_category(message: &str) -> ProviderFailureCategory {
    use ProviderFailureCategory as C;
    // More specific provider categories win over their common HTTP status.
    if test(&AUTHENTICATION, message) {
        C::Authentication
    } else if test(&QUOTA, message) {
        C::Quota
    } else if test(&RATE_LIMIT, message) {
        C::RateLimit
    } else if test(&CONTEXT_WINDOW, message) {
        C::ContextWindow
    } else if test(&TIMEOUT, message) {
        C::Timeout
    } else if test(&SERVICE_UNAVAILABLE, message) {
        C::ServiceUnavailable
    } else if test(&MODEL_UNAVAILABLE, message) {
        C::InvalidRequest
    } else if test(&NETWORK, message) {
        C::Network
    } else if test(&INVALID_REQUEST, message) {
        C::InvalidRequest
    } else {
        C::Unknown
    }
}

/// The transport causes the diagnostics contract admits for `transportCause`
/// (`ENUM_STRING_FIELDS.transportCause` in `main/services/diagnostics-contract.ts`).
pub const DIAGNOSTIC_TRANSPORT_CAUSES: [&str; 8] = [
    "connection-error",
    "dns",
    "connection-reset",
    "connection-refused",
    "socket-closed",
    "websocket-closed",
    "fetch-failed",
    "network-unknown",
];

fn network_transport_cause(message: &str) -> &'static str {
    if test(&CAUSE_DNS, message) {
        "dns"
    } else if test(&CAUSE_RESET, message) {
        "connection-reset"
    } else if test(&CAUSE_REFUSED, message) {
        "connection-refused"
    } else if test(&CAUSE_WEBSOCKET, message) {
        "websocket-closed"
    } else if test(&CAUSE_SOCKET, message) {
        "socket-closed"
    } else if test(&CAUSE_FETCH, message) {
        "fetch-failed"
    } else if test(&CAUSE_CONNECTION, message) {
        "connection-error"
    } else {
        "network-unknown"
    }
}

/// `providerFailureFromTerminalOutcome`: collapse a terminal outcome to closed metadata.
pub fn provider_failure_from_terminal_outcome(outcome: &ProviderFailedTerminalOutcome) -> ProviderFailureV1 {
    use ProviderFailureCategory as C;
    let attempts = if is_safe_integer(outcome.attempts) {
        outcome.attempts.max(0.0).min(f64::from(MAX_PROVIDER_FAILURE_ATTEMPTS)) as u32
    } else {
        0
    };
    let stop_reason = outcome.final_message.as_ref().and_then(|m| m.stop_reason.as_deref());
    let category = match outcome.reason {
        ProviderFailureReason::ContextOverflow => C::ContextWindow,
        ProviderFailureReason::CompactionFailed => C::ContextManagement,
        ProviderFailureReason::OutputLimit => C::OutputLimit,
        _ if stop_reason == Some("length") => C::OutputLimit,
        ProviderFailureReason::Interrupted => C::Interrupted,
        _ if stop_reason == Some("aborted") => C::Interrupted,
        _ => request_failure_category(
            outcome.final_message.as_ref().and_then(|m| m.error_message.as_deref()).unwrap_or(""),
        ),
    };
    ProviderFailureV1 { category, attempts, retry_exhausted: attempts > 1, pictures_refused: false }
}

/// `providerFailureChatMetadata`: `{ providerFailure }` for the append payload.
pub fn provider_failure_chat_metadata(outcome: &ProviderFailedTerminalOutcome) -> Value {
    let mut out = Object::new();
    out.insert("providerFailure", provider_failure_from_terminal_outcome(outcome).to_value());
    Value::Object(out)
}

/// The `DiagnosticSafeFields` `providerFailureDiagnosticFields` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailureDiagnosticFields {
    /// A category, or `model_unavailable`.
    pub provider_category: &'static str,
    /// `provider-request` or `provider-compaction`.
    pub failure_phase: &'static str,
    /// Clamped attempts.
    pub attempts: u32,
    /// Only for network failures; one of [`DIAGNOSTIC_TRANSPORT_CAUSES`].
    pub transport_cause: Option<&'static str>,
    /// First 16 hex digits of SHA-256 over `"<phase>:<category>"` (closed metadata only).
    pub fingerprint: String,
    /// Never set: message-derived categories are hints, not HTTP evidence.
    pub http_status: Option<u16>,
}

impl ProviderFailureDiagnosticFields {
    /// The fields in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("providerCategory", Value::from(self.provider_category));
        out.insert("failurePhase", Value::from(self.failure_phase));
        out.insert("attempts", Value::Number(f64::from(self.attempts)));
        if let Some(cause) = self.transport_cause {
            out.insert("transportCause", Value::from(cause));
        }
        out.insert("fingerprint", Value::from(self.fingerprint.as_str()));
        Value::Object(out)
    }
}

/// `providerFailureDiagnosticFields`: main-only, called before outcome redaction.
pub fn provider_failure_diagnostic_fields(outcome: &ProviderFailedTerminalOutcome) -> ProviderFailureDiagnosticFields {
    let failure = provider_failure_from_terminal_outcome(outcome);
    let message = outcome.final_message.as_ref().and_then(|m| m.error_message.as_deref());
    let provider_category = if failure.category == ProviderFailureCategory::InvalidRequest
        && message.is_some_and(|m| test(&MODEL_UNAVAILABLE, m))
    {
        "model_unavailable"
    } else {
        failure.category.as_str()
    };
    let failure_phase = if outcome.reason == ProviderFailureReason::CompactionFailed {
        "provider-compaction"
    } else {
        "provider-request"
    };
    let digest = Sha256::digest(format!("{failure_phase}:{provider_category}").as_bytes());
    let fingerprint: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    ProviderFailureDiagnosticFields {
        provider_category,
        failure_phase,
        attempts: failure.attempts,
        transport_cause: (failure.category == ProviderFailureCategory::Network)
            .then(|| network_transport_cause(message.unwrap_or(""))),
        fingerprint,
        http_status: None,
    }
}

const CLOSED_NON_PROVIDER_ERRORS: [&str; 2] =
    ["The app cancelled the model operation.", "The local agent runtime failed."];

/// `providerFailureFromLegacyPiMessage`: recover the safe part of a pre-V1 persisted Pi
/// terminal; legacy payloads kept no attempt count, so attempts is 0 (unknown).
pub fn provider_failure_from_legacy_pi_message(value: &Value) -> Option<ProviderFailureV1> {
    let candidate = value.as_object()?;
    if candidate.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let stop_reason = candidate.get("stopReason");
    let error_message = candidate.get("errorMessage").and_then(Value::as_str).filter(|m| !m.is_empty());
    if error_message.is_some_and(|m| CLOSED_NON_PROVIDER_ERRORS.contains(&m)) {
        return None;
    }
    let reason = match (stop_reason.and_then(Value::as_str), error_message) {
        (Some("length"), _) => ProviderFailureReason::OutputLimit,
        (Some("aborted"), Some(_)) => ProviderFailureReason::Interrupted,
        (Some("error"), Some(_)) => ProviderFailureReason::RequestFailed,
        _ => return None,
    };
    Some(provider_failure_from_terminal_outcome(&ProviderFailedTerminalOutcome {
        reason,
        attempts: 0.0,
        final_message: Some(FinalMessage {
            stop_reason: stop_reason.and_then(Value::as_str).map(str::to_owned),
            error_message: error_message.map(str::to_owned),
        }),
    }))
}

/// Compaction trigger in `compactionFailureLogMetadata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionReason {
    /// `threshold`.
    Threshold,
    /// `overflow`.
    Overflow,
    /// `manual`.
    Manual,
}

impl CompactionReason {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Threshold => "threshold",
            Self::Overflow => "overflow",
            Self::Manual => "manual",
        }
    }
}

/// `compactionFailureLogMetadata`: `{ reason }` only; raw text is ignored.
pub fn compaction_failure_log_metadata(reason: CompactionReason, _error_message: Option<&str>) -> Value {
    let mut out = Object::new();
    out.insert("reason", Value::from(reason.as_str()));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::provider_error_log_label;

    // rust-only: main logs `projectDiagnosticError`, never the message.
    #[test]
    fn a_log_label_never_repeats_the_provider() {
        assert_eq!(provider_error_log_label("401 Invalid key: q7Zp0xW3vN8mT2"), "authentication, HTTP 401");
        assert_eq!(provider_error_log_label("the model said q7Zp0xW3vN8mT2"), "unknown");
    }
}
