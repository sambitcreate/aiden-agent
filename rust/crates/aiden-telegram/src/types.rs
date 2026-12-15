//! Shared Telegram channel domain types.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Telegram activity visibility level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TelegramActivityLevel {
    Quiet,
    Thinking,
    Tools,
    Verbose,
}

/// Telegram message rendering mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TelegramRenderingMode {
    Rich,
    Html,
}

/// Telegram voice reply mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TelegramVoiceMode {
    Hidden,
    Mirror,
    Always,
}

/// Per-profile Telegram settings (`TelegramProfileSettings` in TS).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramProfileSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_user_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_previews: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<TelegramActivityLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rendering: Option<TelegramRenderingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_mode: Option<TelegramVoiceMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threaded_mode: Option<bool>,
}

/// Telegram-relevant projection of `AppSettings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramAppSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_allowed_user_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_thinking_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_draft_previews: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_activity: Option<TelegramActivityLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_rendering: Option<TelegramRenderingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_voice_mode: Option<TelegramVoiceMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_threaded_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_active_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_profiles: Option<BTreeMap<String, TelegramProfileSettings>>,
    /// The composer's last choice, the fallback for a profile that never chose its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
}

/// Explicit tri-state field for partial settings patches (distinguishes absent vs cleared).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PatchField<T> {
    #[default]
    Unchanged,
    Set(Option<T>),
}

impl<T> PatchField<T> {
    pub fn some(value: T) -> Self {
        Self::Set(Some(value))
    }

    pub fn clear() -> Self {
        Self::Set(None)
    }
}

/// Partial update patch for `TelegramAppSettings`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelegramSettingsPatch {
    pub telegram_enabled: Option<bool>,
    pub telegram_allowed_user_id: PatchField<i64>,
    pub telegram_provider_id: PatchField<String>,
    pub telegram_model: PatchField<String>,
    pub telegram_thinking_level: PatchField<String>,
    pub telegram_draft_previews: Option<bool>,
    pub telegram_activity: Option<TelegramActivityLevel>,
    pub telegram_rendering: Option<TelegramRenderingMode>,
    pub telegram_voice_mode: Option<TelegramVoiceMode>,
    pub telegram_workspace_id: PatchField<String>,
    pub telegram_threaded_mode: Option<bool>,
    pub last_provider_id: PatchField<String>,
    pub last_model: PatchField<String>,
}

/// Minimal workspace descriptor for Telegram workspace selection and folder validation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramWorkspaceRef {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_path: Option<String>,
}

/// Durable binding between a Bot and a Telegram profile/chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramBotBinding {
    pub bot_id: String,
    pub profile: String,
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub workspace_id: String,
    pub backing_workspace_id: String,
    pub backing_chat_id: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub enabled: bool,
}
