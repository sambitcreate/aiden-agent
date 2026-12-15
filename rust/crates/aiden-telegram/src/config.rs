//! Telegram runtime config store: persists polling offset (`lastUpdateId`)
//! and reads pairing/enablement state from Aiden's settings.
//! Port of `main/services/telegram/telegram-config.ts`.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::types::{TelegramAppSettings, TelegramSettingsPatch};

/// Persisted polling offset state (`telegram-runtime*.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramRuntimeState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_update_id: Option<i64>,
}

/// Snapshot of a Telegram profile's runtime and pairing state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramConfigSnapshot {
    pub enabled: bool,
    pub has_token: bool,
    pub allowed_user_id: Option<i64>,
    pub last_update_id: Option<i64>,
}

/// External dependencies for [`TelegramConfig`].
#[async_trait]
pub trait TelegramConfigDeps: Send + Sync {
    async fn get_settings(&self) -> Result<TelegramAppSettings, String>;
    async fn set_settings(&self, patch: TelegramSettingsPatch) -> Result<TelegramAppSettings, String>;
    async fn has_token(&self) -> Result<bool, String>;
    fn resolve_root_dir(&self) -> PathBuf;
    fn runtime_file_name(&self) -> &str {
        "telegram-runtime.json"
    }
}

/// Durable runtime config store for a Telegram profile.
pub struct TelegramConfig {
    deps: Arc<dyn TelegramConfigDeps>,
    store: DataStore<TelegramRuntimeState>,
}

impl TelegramConfig {
    pub fn new(deps: Arc<dyn TelegramConfigDeps>) -> Self {
        let root_deps = Arc::clone(&deps);
        let file_name = deps.runtime_file_name().to_owned();
        let store = DataStore::new(
            file_name,
            TelegramRuntimeState::default(),
            Arc::new(move || root_deps.resolve_root_dir()),
            DataStoreOptions::default(),
        );
        Self { deps, store }
    }

    /// Persist the polling offset using monotonic max so an older success cannot
    /// rewind past a newer one.
    pub fn persist_offset(&self, update_id: i64) -> Result<(), StoreError> {
        let current = self.store.load()?;
        if current.last_update_id.is_none_or(|prev| update_id > prev) {
            self.store.save(TelegramRuntimeState { last_update_id: Some(update_id) }, &|| true)?;
        }
        Ok(())
    }

    pub fn get_offset(&self) -> Result<Option<i64>, StoreError> {
        Ok(self.store.load()?.last_update_id)
    }

    pub fn clear_offset(&self) -> Result<(), StoreError> {
        self.store.save(TelegramRuntimeState::default(), &|| true)?;
        Ok(())
    }

    pub async fn get_settings(&self) -> Result<TelegramAppSettings, String> {
        self.deps.get_settings().await
    }

    pub async fn set_settings(&self, patch: TelegramSettingsPatch) -> Result<TelegramAppSettings, String> {
        self.deps.set_settings(patch).await
    }

    pub async fn has_token(&self) -> Result<bool, String> {
        self.deps.has_token().await
    }

    pub async fn snapshot(&self) -> Result<TelegramConfigSnapshot, String> {
        let settings = self.deps.get_settings().await?;
        let has_token = self.deps.has_token().await?;
        let last_update_id = self.get_offset().map_err(|e| e.to_string())?;
        Ok(TelegramConfigSnapshot {
            enabled: settings.telegram_enabled.unwrap_or(false),
            has_token,
            allowed_user_id: settings.telegram_allowed_user_id,
            last_update_id,
        })
    }
}
