//! Why a Bot execution could not proceed, and what a blocked run tells the person
//! (`block()` in `main/services/bot-runtime/bot-execution.ts`).

use aiden_pi_ai::types::AssistantMessage;
use serde::{Deserialize, Serialize};

use crate::bot_execution::error_summary::{
    BotProviderErrorSettingsSection, blocked_reason, classify_bot_provider_error, compose_bot_blocked_message,
};

/// `BotExecutionErrorKind`: why an execution operation could not proceed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotExecutionErrorKind {
    ModelUnavailable(BotFallbackReason),
    SpendingUnknown,
    SpendingLimit,
    ImageUnsupported,
    AuthorityRevoked,
    Unavailable,
    CostUnconfirmed,
    CostChanged,
    ForgedCostIntent,
    DifferentDecision,
    InvalidOperation,
    AdmissionRefused,
    /// A connector the Bot may use is not available. It ends the turn: the person tries again.
    ConnectorUnavailable,
    Aborted,
}

/// Structured error returned by the Bot execution layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotExecutionError {
    pub kind: BotExecutionErrorKind,
    pub message: String,
    /// The provider failure behind this error, when one is known.
    pub cause: Option<BotProviderFailure>,
}

/// The provider failure behind a [`BotExecutionError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotProviderFailure {
    /// The provider's own error text, not scrubbed yet.
    pub message: Option<String>,
    /// The settings that can fix it.
    pub settings_section: Option<BotProviderErrorSettingsSection>,
}

impl BotExecutionError {
    /// Construct a new execution error.
    pub fn new(kind: BotExecutionErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), cause: None }
    }

    /// Names the provider response that led to this error.
    #[must_use]
    pub fn caused_by(mut self, response: &AssistantMessage) -> Self {
        self.cause = Some(BotProviderFailure {
            message: response.error_message.clone(),
            settings_section: classify_bot_provider_error(response).category.settings_section(),
        });
        self
    }

    /// The settings that can clear this error, if any.
    pub fn settings_section(&self) -> Option<BotProviderErrorSettingsSection> {
        match (&self.cause, &self.kind) {
            (Some(cause), _) => cause.settings_section,
            (None, BotExecutionErrorKind::ModelUnavailable(BotFallbackReason::CredentialsUnavailable)) => {
                Some(BotProviderErrorSettingsSection::Providers)
            }
            (None, BotExecutionErrorKind::ModelUnavailable(BotFallbackReason::ModelUnavailable)) => {
                Some(BotProviderErrorSettingsSection::Model)
            }
            (None, _) => None,
        }
    }

    /// Typed reason code matching TS `BotSessionError.reason` / block kinds.
    pub fn reason(&self) -> Option<&'static str> {
        match self.kind {
            BotExecutionErrorKind::CostUnconfirmed | BotExecutionErrorKind::CostChanged => Some("spending_unconfirmed"),
            BotExecutionErrorKind::SpendingUnknown => Some("spending_unknown"),
            BotExecutionErrorKind::AdmissionRefused | BotExecutionErrorKind::ConnectorUnavailable => {
                Some("model_error")
            }
            BotExecutionErrorKind::Unavailable | BotExecutionErrorKind::ModelUnavailable(_) => Some("unavailable"),
            _ => None,
        }
    }

    /// The blocked document kind recorded for a blocked turn.
    pub fn blocked_kind(&self) -> &'static str {
        match self.kind {
            BotExecutionErrorKind::SpendingUnknown => "spending_unknown",
            _ => "unavailable",
        }
    }

    /// The person-facing message recorded for a blocked turn (`block()` in `bot-execution.ts`).
    pub fn blocked_message(&self) -> String {
        match self.kind {
            BotExecutionErrorKind::SpendingUnknown => {
                let cause = self.cause.as_ref().and_then(|cause| cause.message.as_deref());
                compose_bot_blocked_message(&self.message, cause)
            }
            BotExecutionErrorKind::SpendingLimit | BotExecutionErrorKind::ImageUnsupported => self.message.clone(),
            _ => blocked_reason(&self.message).unwrap_or_else(|| {
                "This run's saved model or access is unavailable. Review its settings before resuming.".to_owned()
            }),
        }
    }
}

impl std::fmt::Display for BotExecutionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for BotExecutionError {}

/// Reason a pre-dispatch model setup failed and may trigger a configured fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotFallbackReason {
    ModelUnavailable,
    CredentialsUnavailable,
}

impl BotFallbackReason {
    /// The wire reason string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ModelUnavailable => "model_unavailable",
            Self::CredentialsUnavailable => "credentials_unavailable",
        }
    }
}
