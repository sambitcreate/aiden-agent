//! port-of: main/services/telegram/telegram-profile-config.test.ts

use std::collections::BTreeMap;

use aiden_telegram::profile_config::{
    DEFAULT_TELEGRAM_PROFILE, list_telegram_profile_names, normalize_telegram_profile_name, project_telegram_profile,
    telegram_bot_notice_audience_id, telegram_profile_patch, telegram_profile_runtime_file, telegram_profile_token_key,
};
use aiden_telegram::types::{PatchField, TelegramAppSettings, TelegramProfileSettings, TelegramSettingsPatch};

/// ts: named Telegram profiles project isolated settings and storage identities
#[test]
fn named_profiles_project_isolated_settings_and_storage_identities() {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "work".to_owned(),
        TelegramProfileSettings {
            enabled: Some(false),
            model: Some("work-model".to_owned()),
            workspace_id: Some("workspace-1".to_owned()),
            ..Default::default()
        },
    );
    let settings = TelegramAppSettings {
        telegram_enabled: Some(true),
        telegram_model: Some("default-model".to_owned()),
        telegram_profiles: Some(profiles),
        ..Default::default()
    };

    assert_eq!(
        project_telegram_profile(&settings, DEFAULT_TELEGRAM_PROFILE).telegram_model.as_deref(),
        Some("default-model")
    );
    let work = project_telegram_profile(&settings, "work");
    assert_eq!(work.telegram_enabled, Some(false));
    assert_eq!(work.telegram_model.as_deref(), Some("work-model"));
    assert_eq!(work.telegram_workspace_id.as_deref(), Some("workspace-1"));
    assert_eq!(telegram_profile_token_key("work"), "telegram:work");
    assert_eq!(telegram_profile_runtime_file("work"), "telegram-runtime-work.json");
    assert_eq!(telegram_bot_notice_audience_id(" Work ", 12345).unwrap(), "telegram:work:owner:12345");
    assert_eq!(list_telegram_profile_names(&settings), vec!["default".to_owned(), "work".to_owned()]);
}

/// ts: profile patches do not alter another profile
#[test]
fn profile_patches_do_not_alter_another_profile() {
    let mut profiles = BTreeMap::new();
    profiles.insert("work".to_owned(), TelegramProfileSettings { model: Some("old".to_owned()), ..Default::default() });
    profiles
        .insert("home".to_owned(), TelegramProfileSettings { model: Some("home".to_owned()), ..Default::default() });
    let settings = TelegramAppSettings { telegram_profiles: Some(profiles), ..Default::default() };
    let patch = telegram_profile_patch(
        &settings,
        "work",
        &TelegramSettingsPatch { telegram_model: PatchField::some("new".to_owned()), ..Default::default() },
    );
    let patched = patch.telegram_profiles.unwrap();
    assert_eq!(patched["work"].model.as_deref(), Some("new"));
    assert_eq!(patched["home"].model.as_deref(), Some("home"));
}

/// ts: profile names are bounded and reserve routing aliases
#[test]
fn profile_names_are_bounded_and_reserve_routing_aliases() {
    assert_eq!(normalize_telegram_profile_name(" Work2 ").unwrap(), "work2");
    assert!(normalize_telegram_profile_name("main").is_err());
    assert!(normalize_telegram_profile_name("bad-name").is_err());
    assert!(normalize_telegram_profile_name(&"x".repeat(33)).is_err());
    assert!(telegram_bot_notice_audience_id("work", 0).is_err());
}
