//! Live re-proof of every main-owned identity behind an already resolved Telegram Bot route.
//! Port of `main/services/telegram/telegram-bot-binding-validation.ts`.

use std::sync::Arc;

use async_trait::async_trait;

use crate::binding_store::{TelegramBotBinding, local_computer_noun};
use crate::queue::TelegramBotBindingSnapshot;

/// Fixed product-safe copy returned by [`TelegramBotBindingValidator`].
pub struct TelegramBotBindingValidationCopy;

impl TelegramBotBindingValidationCopy {
    pub fn temporarily_unavailable() -> String {
        format!("This bot is temporarily unavailable. Open Aiden on your {} to repair it.", local_computer_noun())
    }

    pub const UNAVAILABLE_OR_ARCHIVED: &'static str = "This bot is unavailable or archived.";
    pub const BINDING_CHANGED: &'static str = "This Telegram bot binding has changed or was disabled.";
    pub const CONVERSATION_MISMATCH: &'static str =
        "This Telegram bot binding no longer matches the bot’s private conversation.";
    pub const OWNER_MISMATCH: &'static str = "The Telegram profile owner no longer matches this bot binding.";
}

/// Managed workspace identity returned by [`TelegramBotBindingValidationDeps::resolve_managed_workspace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedManagedWorkspace {
    pub bot_id: String,
    pub workspace_id: String,
}

/// Chat access identity returned by [`TelegramBotBindingValidationDeps::get_chat_access`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedChatAccess {
    pub bot_id: String,
    pub chat_id: String,
}

/// Dependencies for [`TelegramBotBindingValidator`].
#[async_trait]
pub trait TelegramBotBindingValidationDeps: Send + Sync {
    async fn get_bot(&self, bot_id: &str) -> Result<Option<String>, String>;
    async fn get_profile_owner_user_id(&self, profile: &str) -> Result<Option<i64>, String>;
    async fn get_active_binding(&self, bot_id: &str) -> Result<Option<TelegramBotBinding>, String>;
    async fn resolve_managed_workspace(&self, bot_id: &str) -> Result<ValidatedManagedWorkspace, String>;
    async fn get_chat_access(&self, chat_id: &str) -> Result<ValidatedChatAccess, String>;
}

fn same_active_binding(expected: &TelegramBotBindingSnapshot, actual: Option<&TelegramBotBinding>) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    actual.enabled
        && actual.bot_id == expected.bot_id
        && actual.profile == expected.profile
        && actual.chat_id == expected.chat_id
        && actual.thread_id == expected.thread_id
        && actual.owner_user_id == expected.owner_user_id
        && actual.workspace_id == expected.workspace_id
        && actual.backing_workspace_id == expected.backing_workspace_id
        && actual.backing_chat_id == expected.backing_chat_id
}

/// Validator that re-proves all 5 identities behind a resolved Telegram Bot binding.
#[derive(Clone)]
pub struct TelegramBotBindingValidator {
    deps: Arc<dyn TelegramBotBindingValidationDeps>,
}

impl TelegramBotBindingValidator {
    pub fn new(deps: Arc<dyn TelegramBotBindingValidationDeps>) -> Self {
        Self { deps }
    }

    /// Returns `Ok(())` if the binding is exact and live, or `Err(fixed_copy)` otherwise.
    pub async fn validate(&self, binding: &TelegramBotBindingSnapshot) -> Result<(), String> {
        let (bot_res, owner_res, active_res, ws_res, access_res) = tokio::join!(
            self.deps.get_bot(&binding.bot_id),
            self.deps.get_profile_owner_user_id(&binding.profile),
            self.deps.get_active_binding(&binding.bot_id),
            self.deps.resolve_managed_workspace(&binding.bot_id),
            self.deps.get_chat_access(&binding.backing_chat_id),
        );

        let (Ok(bot), Ok(owner_user_id), Ok(active_binding), Ok(managed_workspace), Ok(access)) =
            (bot_res, owner_res, active_res, ws_res, access_res)
        else {
            return Err(TelegramBotBindingValidationCopy::temporarily_unavailable());
        };

        if bot.as_deref() != Some(binding.bot_id.as_str()) {
            return Err(TelegramBotBindingValidationCopy::UNAVAILABLE_OR_ARCHIVED.to_owned());
        }
        if !same_active_binding(binding, active_binding.as_ref()) {
            return Err(TelegramBotBindingValidationCopy::BINDING_CHANGED.to_owned());
        }
        if managed_workspace.bot_id != binding.bot_id
            || managed_workspace.workspace_id != binding.backing_workspace_id
            || access.bot_id != binding.bot_id
            || access.chat_id != binding.backing_chat_id
        {
            return Err(TelegramBotBindingValidationCopy::CONVERSATION_MISMATCH.to_owned());
        }
        if owner_user_id != Some(binding.owner_user_id) {
            return Err(TelegramBotBindingValidationCopy::OWNER_MISMATCH.to_owned());
        }
        Ok(())
    }
}
