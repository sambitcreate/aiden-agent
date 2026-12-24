//! Shared capability errors: `BotCapabilityUnavailableError` from
//! `main/services/bot-capability-store-core.ts` and the checkpoint uncertainty error from
//! `main/services/bot-capability-state-checkpoint.ts`.

use std::fmt;

use aiden_shared::bots::secret_service_errors::BotSecretServiceFailureReason;

/// `BotCapabilityUnavailableError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityUnavailableError {
    /// The error message shown to the caller.
    pub message: String,
    /// Optional closed Linux Secret Service failure classification (`#1080`).
    pub reason: Option<BotSecretServiceFailureReason>,
}

impl BotCapabilityUnavailableError {
    /// The default message.
    pub fn new() -> Self {
        Self { message: "Bot access is unavailable and must be repaired.".to_owned(), reason: None }
    }

    /// A specific unavailable message.
    pub fn with_message(message: impl Into<String>) -> Self {
        Self { message: message.into(), reason: None }
    }

    /// A specific unavailable message with a closed Secret Service failure reason (`#1080`).
    pub fn with_reason(message: impl Into<String>, reason: BotSecretServiceFailureReason) -> Self {
        Self { message: message.into(), reason: Some(reason) }
    }
}

impl Default for BotCapabilityUnavailableError {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for BotCapabilityUnavailableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BotCapabilityUnavailableError {}

/// `BotCapabilityCommitUncertainError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityCommitUncertainError {
    /// The error message.
    pub message: String,
    /// Description of the underlying commit failure.
    pub commit_cause: String,
}

impl BotCapabilityCommitUncertainError {
    /// Wrap a commit cause with the fixed uncertain message.
    pub fn new(cause: impl fmt::Display) -> Self {
        Self {
            message: "Bot access may have changed without completing its rollback checkpoint. Restart Aiden to reconcile it safely.".to_owned(),
            commit_cause: cause.to_string(),
        }
    }
}

impl fmt::Display for BotCapabilityCommitUncertainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BotCapabilityCommitUncertainError {}
