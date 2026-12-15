//! Renderer-safe error mapping for Bot create and access-update handlers.
//! Port of `main/handlers/bot-renderer-errors.ts`.

use aiden_bots::application_service::BotApplicationError;
use aiden_bots::capability::shared::{BotCapabilityValidationError, CapabilityError};
use aiden_bots::runtime_inventory_lease::BotRuntimeInventoryLeaseInvalidError;
use thiserror::Error;

/// Creating a Bot has no earlier choices to review: when the runtime inventory
/// kept changing through every retry, ask for a plain retry instead.
pub const BOT_CREATE_RETRY_MESSAGE: &str = "Aiden couldn't create this Bot. Try again.";

/// Error message when Bot access-update retries lose every inventory race.
pub const BOT_ACCESS_RETRY_MESSAGE: &str = "Bot capabilities kept changing. Review the latest choices and try again.";

/// Error message when the target Bot no longer exists.
pub const BOT_MISSING_MESSAGE: &str = "This Bot no longer exists.";

/// Error message when the Bot's revision or catalog changed concurrently.
pub const BOT_CHANGED_MESSAGE: &str = "This Bot changed. Refresh it before trying again.";

/// Error message when a chat/Bot access update exceeds its policy.
pub const BOT_SUBSET_MESSAGE: &str = "This Bot cannot use more access than its policy allows.";

/// Error message when selected Bot access is unavailable.
pub const BOT_UNAVAILABLE_MESSAGE: &str = "Some selected Bot access is unavailable. Refresh and review it.";

/// Input error categories that can cross Bot create / access-update handlers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BotHandlerError {
    #[error("{0}")]
    InventoryLeaseInvalid(#[from] BotRuntimeInventoryLeaseInvalidError),
    #[error("{0}")]
    Application(BotApplicationError),
    #[error("{0}")]
    Capability(CapabilityError),
    #[error("{0}")]
    Validation(#[from] BotCapabilityValidationError),
    #[error("{0}")]
    Other(String),
}

impl From<BotApplicationError> for BotHandlerError {
    fn from(value: BotApplicationError) -> Self {
        Self::Application(value)
    }
}

impl From<CapabilityError> for BotHandlerError {
    fn from(value: CapabilityError) -> Self {
        Self::Capability(value)
    }
}

impl From<String> for BotHandlerError {
    fn from(value: String) -> Self {
        Self::Other(value)
    }
}

impl From<&str> for BotHandlerError {
    fn from(value: &str) -> Self {
        Self::Other(value.to_owned())
    }
}

/// Surface the same recovery guidance the remote protocol gives iOS so the Mac
/// editor can reconcile instead of showing a raw service error.
pub fn bot_access_update_renderer_error(error: BotHandlerError) -> String {
    match error {
        BotHandlerError::InventoryLeaseInvalid(_)
        | BotHandlerError::Application(BotApplicationError::InventoryLeaseInvalid(_)) => {
            BOT_ACCESS_RETRY_MESSAGE.to_owned()
        }
        BotHandlerError::Application(BotApplicationError::MissingBot) => BOT_MISSING_MESSAGE.to_owned(),
        BotHandlerError::Application(BotApplicationError::RevisionConflict { .. })
        | BotHandlerError::Capability(CapabilityError::RevisionConflict(_) | CapabilityError::CatalogConflict(_)) => {
            BOT_CHANGED_MESSAGE.to_owned()
        }
        BotHandlerError::Capability(CapabilityError::Subset) => BOT_SUBSET_MESSAGE.to_owned(),
        BotHandlerError::Application(BotApplicationError::CapabilityUnavailable(_))
        | BotHandlerError::Capability(CapabilityError::Unavailable(_)) => BOT_UNAVAILABLE_MESSAGE.to_owned(),
        BotHandlerError::Capability(CapabilityError::Validation(message)) => message,
        BotHandlerError::Validation(err) => err.message,
        BotHandlerError::Application(other) => other.to_string(),
        BotHandlerError::Capability(other) => other.to_string(),
        BotHandlerError::Other(message) => message,
    }
}

/// Creating a Bot has no earlier choices to review: when the runtime inventory
/// kept changing through every retry, ask for a plain retry instead.
pub fn bot_create_renderer_error(error: BotHandlerError) -> String {
    match error {
        BotHandlerError::InventoryLeaseInvalid(_)
        | BotHandlerError::Application(BotApplicationError::InventoryLeaseInvalid(_)) => {
            BOT_CREATE_RETRY_MESSAGE.to_owned()
        }
        other => bot_access_update_renderer_error(other),
    }
}
