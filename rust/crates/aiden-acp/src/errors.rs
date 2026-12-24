//! Shared failure vocabulary for ACP harness providers (`main/services/acp/errors.ts`).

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
