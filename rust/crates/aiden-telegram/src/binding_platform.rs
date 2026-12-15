//! Platform-unsupported Telegram Bot binding store (Linux fallback for ordinary Telegram routing).
//! Port of `main/services/telegram/telegram-bot-binding-platform.ts`.

use async_trait::async_trait;
use thiserror::Error;

use crate::binding_store::{TelegramBotBinding, TelegramBotBindingInput, TelegramBotBindingStorePort};

/// Fixed error message when Bots are unavailable on the current platform.
pub const TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE: &str = "Bots are not available on this platform.";

/// Error returned when a Bot binding mutation is attempted on an unsupported platform.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE}")]
pub struct TelegramBotBindingsUnsupportedError;

/// Fail-closed Bot binding store for platforms without Bots support:
/// reads return empty/None, `unbind_profile` returns 0, and `bind`/`unbind` fail closed.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableTelegramBotBindingStore;

#[async_trait]
impl TelegramBotBindingStorePort for UnavailableTelegramBotBindingStore {
    async fn assert_healthy(&self) -> Result<(), String> {
        Ok(())
    }

    async fn list(&self, _include_disabled: bool) -> Result<Vec<TelegramBotBinding>, String> {
        Ok(Vec::new())
    }

    async fn get(&self, _bot_id: &str, _include_disabled: bool) -> Result<Option<TelegramBotBinding>, String> {
        Ok(None)
    }

    async fn resolve(
        &self,
        _profile: &str,
        _chat_id: i64,
        _thread_id: Option<i64>,
    ) -> Result<Option<TelegramBotBinding>, String> {
        Ok(None)
    }

    async fn bind(&self, _input: TelegramBotBindingInput) -> Result<TelegramBotBinding, String> {
        Err(TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE.to_owned())
    }

    async fn unbind(&self, _bot_id: &str) -> Result<TelegramBotBinding, String> {
        Err(TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE.to_owned())
    }

    async fn unbind_profile(&self, _profile: &str) -> Result<usize, String> {
        Ok(0)
    }
}

/// Platform-gated Bot notice revocation helper: never touches Bot notice storage when
/// `bots_supported` is false (e.g. on Linux during ordinary Telegram cleanup).
pub async fn revoke_telegram_bot_notice_if_supported<F, Fut>(
    bots_supported: bool,
    audience_id: &str,
    revoke: F,
) -> Result<(), String>
where
    F: FnOnce(&str) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    if !bots_supported {
        return Ok(());
    }
    revoke(audience_id).await
}
