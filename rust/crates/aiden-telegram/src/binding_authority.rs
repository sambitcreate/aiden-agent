//! Deliberately small authority-reduction surface for Telegram Bot routes.
//! Port of `main/services/telegram/telegram-bot-binding-authority.ts`.

use std::sync::Arc;

use async_trait::async_trait;

use crate::binding_store::{TelegramBotBinding, TelegramBotBindingStorePort};

/// Narrowing-only port exposing only `unbind` and `unbind_profile`.
#[async_trait]
pub trait TelegramBotBindingNarrowingPort: Send + Sync {
    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String>;
    async fn unbind_profile(&self, profile: &str) -> Result<usize, String>;
}

#[async_trait]
impl<T: TelegramBotBindingStorePort + ?Sized> TelegramBotBindingNarrowingPort for T {
    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String> {
        TelegramBotBindingStorePort::unbind(self, bot_id).await
    }

    async fn unbind_profile(&self, profile: &str) -> Result<usize, String> {
        TelegramBotBindingStorePort::unbind_profile(self, profile).await
    }
}

/// Reduction-only authority handle: exposes `disable_bot` and `disable_profile` only,
/// never widening (`bind`) and never swallowing protected-store errors.
#[derive(Clone)]
pub struct TelegramBotBindingAuthorityNarrower {
    store: Arc<dyn TelegramBotBindingNarrowingPort>,
}

impl TelegramBotBindingAuthorityNarrower {
    pub fn new(store: Arc<dyn TelegramBotBindingNarrowingPort>) -> Self {
        Self { store }
    }

    pub async fn disable_bot(&self, bot_id: &str) -> Result<TelegramBotBinding, String> {
        self.store.unbind(bot_id).await
    }

    pub async fn disable_profile(&self, profile: &str) -> Result<usize, String> {
        self.store.unbind_profile(profile).await
    }
}
