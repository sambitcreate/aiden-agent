//! port-of: main/handlers/bot-renderer-errors.test.ts

use aiden_bot_handlers::bot_renderer_errors::{
    BotHandlerError, bot_access_update_renderer_error, bot_create_renderer_error,
};
use aiden_bots::capability::shared::{BotCapabilityValidationError, CapabilityError};
use aiden_bots::runtime_inventory_lease::BotRuntimeInventoryLeaseInvalidError;
use pretty_assertions::assert_eq;

/// ts: a Bot create that loses every inventory race asks for a retry, not a review of choices
#[test]
fn bot_create_inventory_race_asks_for_retry() {
    let created = bot_create_renderer_error(BotHandlerError::from(BotRuntimeInventoryLeaseInvalidError));
    assert_eq!(created, "Aiden couldn't create this Bot. Try again.");
    assert!(!created.to_lowercase().contains("choices"));
    assert!(!created.to_lowercase().contains("capabilities"));

    let saved = bot_access_update_renderer_error(BotHandlerError::from(BotRuntimeInventoryLeaseInvalidError));
    assert_eq!(saved, "Bot capabilities kept changing. Review the latest choices and try again.");
}

/// ts: create and access saves share the remaining recovery guidance
#[test]
fn create_and_access_saves_share_recovery_guidance() {
    let validation = BotCapabilityValidationError::new("Choose a model this Bot can use.");
    assert_eq!(
        bot_create_renderer_error(BotHandlerError::from(validation.clone())),
        "Choose a model this Bot can use."
    );
    assert_eq!(bot_access_update_renderer_error(BotHandlerError::from(validation)), "Choose a model this Bot can use.");
    assert_eq!(
        bot_create_renderer_error(BotHandlerError::from(CapabilityError::RevisionConflict("revision:1".to_owned()))),
        "This Bot changed. Refresh it before trying again."
    );
    assert_eq!(bot_create_renderer_error(BotHandlerError::from("disk full")), "disk full");
}
