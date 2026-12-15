//! Named Telegram profile projection and migration helpers.
//! Port of `main/services/telegram/telegram-profile-config.ts`.

use std::collections::BTreeMap;

use crate::types::{PatchField, TelegramAppSettings, TelegramProfileSettings, TelegramSettingsPatch};

/// Default Telegram profile name.
pub const DEFAULT_TELEGRAM_PROFILE: &str = "default";

const RESERVED_PROFILE_NAMES: &[&str] = &["main", "active"];

/// Normalize and validate a Telegram profile name.
pub fn normalize_telegram_profile_name(value: &str) -> Result<String, String> {
    let profile = value.trim().to_ascii_lowercase();
    let valid_chars = !profile.is_empty()
        && profile.len() <= 32
        && profile.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !valid_chars || RESERVED_PROFILE_NAMES.contains(&profile.as_str()) {
        return Err(
            "Telegram profile names use 1–32 lowercase letters or digits; main and active are reserved.".to_owned()
        );
    }
    Ok(profile)
}

/// Keyring / secret store key for a Telegram profile's bot token.
pub fn telegram_profile_token_key(profile: &str) -> String {
    if profile == DEFAULT_TELEGRAM_PROFILE { "telegram".to_owned() } else { format!("telegram:{profile}") }
}

/// Main-only stable principal for the Full Access notice. Pairing a different
/// Telegram owner produces a different audience even when the profile name is
/// reused; reset/delete explicitly revoke the old audience as well.
pub fn telegram_bot_notice_audience_id(profile: &str, owner_user_id: i64) -> Result<String, String> {
    let normalized = normalize_telegram_profile_name(profile)?;
    if owner_user_id <= 0 || owner_user_id > 9_007_199_254_740_991 {
        return Err("Telegram Bot access requires a paired owner.".to_owned());
    }
    Ok(format!("telegram:{normalized}:owner:{owner_user_id}"))
}

/// Filename for a Telegram profile's runtime offset state.
pub fn telegram_profile_runtime_file(profile: &str) -> String {
    if profile == DEFAULT_TELEGRAM_PROFILE {
        "telegram-runtime.json".to_owned()
    } else {
        format!("telegram-runtime-{profile}.json")
    }
}

/// Extract per-profile settings from `TelegramAppSettings`.
pub fn telegram_profile_from_settings(settings: &TelegramAppSettings, profile: &str) -> TelegramProfileSettings {
    if profile != DEFAULT_TELEGRAM_PROFILE {
        return settings
            .telegram_profiles
            .as_ref()
            .and_then(|profiles| profiles.get(profile))
            .cloned()
            .unwrap_or_default();
    }
    TelegramProfileSettings {
        enabled: settings.telegram_enabled,
        allowed_user_id: settings.telegram_allowed_user_id,
        provider_id: settings.telegram_provider_id.clone(),
        model: settings.telegram_model.clone(),
        thinking_level: settings.telegram_thinking_level.clone(),
        draft_previews: settings.telegram_draft_previews,
        activity: settings.telegram_activity,
        rendering: settings.telegram_rendering,
        voice_mode: settings.telegram_voice_mode,
        workspace_id: settings.telegram_workspace_id.clone(),
        threaded_mode: settings.telegram_threaded_mode,
    }
}

/// Project a named profile onto the top-level `telegram*` fields of `TelegramAppSettings`.
pub fn project_telegram_profile(settings: &TelegramAppSettings, profile: &str) -> TelegramAppSettings {
    let selected = telegram_profile_from_settings(settings, profile);
    TelegramAppSettings {
        telegram_enabled: selected.enabled,
        telegram_allowed_user_id: selected.allowed_user_id,
        telegram_provider_id: selected.provider_id,
        telegram_model: selected.model,
        telegram_thinking_level: selected.thinking_level,
        telegram_draft_previews: selected.draft_previews,
        telegram_activity: selected.activity,
        telegram_rendering: selected.rendering,
        telegram_voice_mode: selected.voice_mode,
        telegram_workspace_id: selected.workspace_id,
        telegram_threaded_mode: selected.threaded_mode,
        telegram_active_profile: settings.telegram_active_profile.clone(),
        telegram_profiles: settings.telegram_profiles.clone(),
        last_provider_id: settings.last_provider_id.clone(),
        last_model: settings.last_model.clone(),
    }
}

/// Build an isolated settings update containing only the changed profile.
pub fn telegram_profile_patch(
    settings: &TelegramAppSettings,
    profile: &str,
    patch: &TelegramSettingsPatch,
) -> TelegramAppSettings {
    let mut next = telegram_profile_from_settings(settings, profile);
    if let Some(enabled) = patch.telegram_enabled {
        next.enabled = Some(enabled);
    }
    if let PatchField::Set(v) = &patch.telegram_allowed_user_id {
        next.allowed_user_id = *v;
    }
    if let PatchField::Set(v) = &patch.telegram_provider_id {
        next.provider_id = v.clone();
    }
    if let PatchField::Set(v) = &patch.telegram_model {
        next.model = v.clone();
    }
    if let PatchField::Set(v) = &patch.telegram_thinking_level {
        next.thinking_level = v.clone();
    }
    if let Some(draft_previews) = patch.telegram_draft_previews {
        next.draft_previews = Some(draft_previews);
    }
    if let Some(activity) = patch.telegram_activity {
        next.activity = Some(activity);
    }
    if let Some(rendering) = patch.telegram_rendering {
        next.rendering = Some(rendering);
    }
    if let Some(voice_mode) = patch.telegram_voice_mode {
        next.voice_mode = Some(voice_mode);
    }
    if let PatchField::Set(v) = &patch.telegram_workspace_id {
        next.workspace_id = v.clone();
    }
    if let Some(threaded_mode) = patch.telegram_threaded_mode {
        next.threaded_mode = Some(threaded_mode);
    }

    if profile != DEFAULT_TELEGRAM_PROFILE {
        let mut profiles: BTreeMap<String, TelegramProfileSettings> =
            settings.telegram_profiles.clone().unwrap_or_default();
        profiles.insert(profile.to_owned(), next);
        return TelegramAppSettings { telegram_profiles: Some(profiles), ..Default::default() };
    }

    TelegramAppSettings {
        telegram_enabled: next.enabled,
        telegram_allowed_user_id: next.allowed_user_id,
        telegram_provider_id: next.provider_id,
        telegram_model: next.model,
        telegram_thinking_level: next.thinking_level,
        telegram_draft_previews: next.draft_previews,
        telegram_activity: next.activity,
        telegram_rendering: next.rendering,
        telegram_voice_mode: next.voice_mode,
        telegram_workspace_id: next.workspace_id,
        telegram_threaded_mode: next.threaded_mode,
        ..Default::default()
    }
}

/// List all Telegram profile names with `"default"` first, then sorted alphabetically.
pub fn list_telegram_profile_names(settings: &TelegramAppSettings) -> Vec<String> {
    let mut names = vec![DEFAULT_TELEGRAM_PROFILE.to_owned()];
    if let Some(profiles) = &settings.telegram_profiles {
        for key in profiles.keys() {
            if key != DEFAULT_TELEGRAM_PROFILE && !names.contains(key) {
                names.push(key.clone());
            }
        }
    }
    names[1..].sort_by(|a, b| aiden_shared::js::locale_compare(a, b));
    names
}
