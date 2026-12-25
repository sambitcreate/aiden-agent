//! An access update as the application takes it, from one the strict parsers accepted.

use super::{AppBotAccessUpdate, AppChatAccessUpdate};
use crate::capability::shared::{BotAccessUpdate, BotChatAccessUpdate, BotModelSelection};

impl From<BotAccessUpdate> for AppBotAccessUpdate {
    fn from(update: BotAccessUpdate) -> Self {
        let named = |chosen: Option<Option<BotModelSelection>>| {
            chosen.map(|model| model.map(|model| (model.provider_id, model.model_id)))
        };
        match update {
            BotAccessUpdate::Full { catalog_revision, provider_id, model_id, web_search_enabled, vision_model } => {
                Self {
                    access_mode: "full".to_owned(),
                    catalog_revision,
                    // The parser takes no other.
                    confirmed_foreground: Some(true),
                    web_search_enabled,
                    provider_id,
                    model_id,
                    custom: None,
                    vision_model: named(vision_model),
                }
            }
            BotAccessUpdate::Custom { catalog_revision, custom, vision_model } => Self {
                access_mode: "custom".to_owned(),
                catalog_revision,
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(custom),
                vision_model: named(vision_model),
            },
        }
    }
}

impl From<BotChatAccessUpdate> for AppChatAccessUpdate {
    fn from(update: BotChatAccessUpdate) -> Self {
        let (mode, catalog_revision, expected_bot_policy_revision, custom) = match update {
            BotChatAccessUpdate::Inherit { catalog_revision, expected_bot_policy_revision } => {
                ("inherit", catalog_revision, expected_bot_policy_revision, None)
            }
            BotChatAccessUpdate::Custom { catalog_revision, expected_bot_policy_revision, custom } => {
                ("custom", catalog_revision, expected_bot_policy_revision, Some(custom))
            }
        };
        Self { mode: mode.to_owned(), catalog_revision, expected_bot_policy_revision, custom }
    }
}
