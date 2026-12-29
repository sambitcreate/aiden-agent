//! Shared failure vocabulary for ACP harness providers (`main/services/acp/errors.ts`).

use std::sync::LazyLock;

use aiden_shared::js::is_js_whitespace;
use aiden_shared::stderr_diagnostics::strip_ansi;
use regex::{Regex, RegexSet};

/// `MAX_STDERR_CAUSE_CODE_POINTS`.
pub const MAX_STDERR_CAUSE_CODE_POINTS: usize = 300;

/// `CRASH_CAUSE_TIERS`: what a line that names the cause of a crash looks like, best first.
const CRASH_CAUSE_TIERS: [&[&str]; 4] = [
    // Explicit runtime out-of-memory lines.
    &[
        r"(?i)(?-u:\b)fatal error:\s*runtime:\s*out of memory(?-u:\b)",
        r"(?i)(?-u:\b)JavaScript heap out of memory(?-u:\b)",
    ],
    // Panic and fatal runtime headers (Go, V8/C++, Python, Rust).
    &[r"(?i)^(?:\[[^\]]+\]\s*)?(?:fatal error|Fatal Python error|panic):\s*\S", r"^thread '[^']+' panicked at(?-u:\b)"],
    // Fatal signals and other out-of-memory lines.
    &[
        r"^(?:\[signal\s+)?SIG(?:SEGV|ABRT|BUS|FPE|ILL|KILL|TRAP|SYS|TERM|PIPE)(?-u:\b)",
        r"(?i)^(?:fatal\s+)?signal:\s*\S",
        r"(?i)^(?:Segmentation fault|Bus error|Illegal instruction|Floating point exception|Abort trap|Aborted|Killed|terminate called(?-u:\b)|Assertion(?-u:\b).*(?-u:\b)failed)",
        r"(?i)(?-u:\b)(?:runtime:\s*)?out of memory(?-u:\b)",
    ],
    // Exceptions, logged errors, and spawn, network, proxy and sign-in failures.
    &[
        r"^(?:\[[^\]]+\]\s*)?(?:[A-Z][A-Za-z0-9_]*Error|Exception|ERR!?|ERROR|FATAL|CRITICAL)(?:\s*:|\s+\[|\s+[-–—])",
        r"(?i)^(?:\[[^\]]+\]\s*)?(?:error|fatal):\s*\S",
        r"^[EF][0-9]{4}\s+",
        r"(?i)^spawn failed:\s*\S",
        r"(?i)(?-u:\b)(?:ECONNREFUSED|ECONNRESET|ETIMEDOUT|ENOTFOUND|EAI_AGAIN|EHOSTUNREACH|ENETUNREACH|EPIPE|EACCES|ENOENT|proxyconnect|dial tcp|authentication failed|unauthorized|forbidden|invalid_grant|token expired|timed? out|connection refused|connection reset)(?-u:\b)",
    ],
];

/// The text with secrets and every address with a scheme hidden (`redactStderrCause`).
fn redact_stderr_cause(text: &str) -> String {
    static URL_LITERAL: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#"(?i)(?-u:\b)[a-z][a-z0-9+.-]*://(?:\[redacted\]|[^\s"'<>()\[\]])+"#).ok());
    let redacted = redact_secrets(text);
    match URL_LITERAL.as_ref() {
        Some(url) => url.replace_all(&redacted, "[redacted]").into_owned(),
        // Without the pattern an address could stay readable, so nothing is shown.
        None => String::new(),
    }
}

/// The one line of an agent's last error output that best names why it stopped: redacted, on one
/// line, at most [`MAX_STDERR_CAUSE_CODE_POINTS`] long (`extractStderrCrashCause`). Secrets are
/// hidden before a line is picked and before it is cut, so no part of one can remain.
pub fn extract_stderr_crash_cause(stderr_tail: &str) -> Option<String> {
    static TIERS: LazyLock<Vec<RegexSet>> =
        LazyLock::new(|| CRASH_CAUSE_TIERS.iter().filter_map(|tier| RegexSet::new(*tier).ok()).collect());
    let sanitized = redact_stderr_cause(&strip_ansi(stderr_tail));
    let lines: Vec<&str> = sanitized
        .split(['\n', '\r'])
        .map(|line| line.trim_matches(is_js_whitespace))
        .filter(|line| !line.is_empty())
        .collect();
    let chosen =
        TIERS.iter().find_map(|tier| lines.iter().rev().find(|line| tier.is_match(line))).or_else(|| lines.last())?;
    let words: Vec<&str> = chosen.split(is_js_whitespace).filter(|word| !word.is_empty()).collect();
    let collapsed = redact_stderr_cause(&words.join(" "));
    if collapsed.chars().count() <= MAX_STDERR_CAUSE_CODE_POINTS {
        return Some(collapsed).filter(|cause| !cause.is_empty());
    }
    let cut: String = collapsed.chars().take(MAX_STDERR_CAUSE_CODE_POINTS - 1).collect();
    Some(format!("{}…", cut.trim_end_matches(is_js_whitespace)))
}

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

/// Remove credential shapes and registered secrets from text that may be shown or logged
/// (`redactSecrets`).
pub fn redact_secrets(text: &str) -> String {
    aiden_shared::redaction::redact_diagnostic_text(text)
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
