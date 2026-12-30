//! What a Bot is told when the access it was given is not there any more.

use crate::capability::bindings::BotCapabilityDriftIssue;

/// `BotCapabilityBindingDriftError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityBindingDriftError {
    /// The drift issues.
    pub issues: Vec<BotCapabilityDriftIssue>,
}

impl BotCapabilityBindingDriftError {
    /// The error for `issues`.
    pub fn new(issues: Vec<BotCapabilityDriftIssue>) -> Self {
        Self { issues }
    }
}

impl std::fmt::Display for BotCapabilityBindingDriftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Some selected Bot access changed or is unavailable. Review it before this Bot acts.")
    }
}

impl std::error::Error for BotCapabilityBindingDriftError {}
