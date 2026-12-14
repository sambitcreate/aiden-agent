//! Shared failure vocabulary for ACP harness providers (`main/services/acp/errors.ts`).

use std::sync::LazyLock;

use regex::Regex;

/// `AcpHarnessErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpHarnessErrorCode {
    Aborted,
    Auth,
    Install,
    InvalidInput,
    ProcessExit,
    Protocol,
    Spawn,
    Timeout,
    Unavailable,
}

/// `AcpHarnessError`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct AcpHarnessError {
    pub code: AcpHarnessErrorCode,
    pub message: String,
    pub rpc_code: Option<i64>,
}

impl AcpHarnessError {
    pub fn new(code: AcpHarnessErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), rpc_code: None }
    }

    pub fn with_rpc_code(mut self, rpc_code: Option<i64>) -> Self {
        self.rpc_code = rpc_code;
        self
    }
}

static RE_BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(Bearer)\s+[A-Za-z0-9._~+/=-]{8,}").unwrap_or_else(|_| unreachable!()));
static RE_YA29: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bya29\.[A-Za-z0-9._-]+").unwrap_or_else(|_| unreachable!()));
static RE_REFRESH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b1//[A-Za-z0-9._-]{20,}").unwrap_or_else(|_| unreachable!()));
static RE_AIZA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bAIza[0-9A-Za-z_-]{20,}").unwrap_or_else(|_| unreachable!()));
static RE_JSON_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)("?(?:access_token|refresh_token|id_token|api[-_]?key|client_secret)"?\s*[:=]\s*"?)[^"\s,&]+"#)
        .unwrap_or_else(|_| unreachable!())
});
static RE_QUERY_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([?&](?:code|state|code_challenge|code_verifier|client_id)=)[^&\s"]+"#)
        .unwrap_or_else(|_| unreachable!())
});

/// Remove credential-shaped substrings from text that may be shown or logged (`redactSecrets`).
pub fn redact_secrets(text: &str) -> String {
    let s = RE_BEARER.replace_all(text, "$1 [redacted]");
    let s = RE_YA29.replace_all(&s, "[redacted-token]");
    let s = RE_REFRESH.replace_all(&s, "[redacted-token]");
    let s = RE_AIZA.replace_all(&s, "[redacted-key]");
    let s = RE_JSON_SECRET.replace_all(&s, "${1}[redacted]");
    RE_QUERY_SECRET.replace_all(&s, "${1}[redacted]").into_owned()
}

pub fn abort_error(message: Option<&str>) -> AcpHarnessError {
    AcpHarnessError::new(AcpHarnessErrorCode::Aborted, message.unwrap_or("The request was cancelled."))
}

pub fn is_abort_error(err: &AcpHarnessError) -> bool {
    err.code == AcpHarnessErrorCode::Aborted
}

pub fn error_message(message: &str) -> String {
    redact_secrets(message)
}
