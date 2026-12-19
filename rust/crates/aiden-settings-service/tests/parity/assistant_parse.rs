//! port-of: main/handlers/assistant-parse.test.ts

use aiden_json::{Object, Value, json};
use aiden_settings_service::runtime_settings::assistant_config_from;

fn config(settings: &Value) -> Object {
    assistant_config_from(settings.as_object().unwrap())
}

/// ts: defaults keep background activity off while the Aiden shortcut is available
#[test]
fn defaults_keep_background_activity_off_while_the_aiden_shortcut_is_available() {
    let defaults = config(&json!({}));
    assert_eq!(defaults.get("enabled"), Some(&json!(false)));
    assert_eq!(defaults.get("hotkeyEnabled"), Some(&json!(true)));
    assert_eq!(defaults.get("hotkeyAccelerator"), Some(&json!("Command+Alt+A")));
    assert_eq!(defaults.get("providerId"), None);
    assert_eq!(defaults.get("settingsPermission"), Some(&json!("ask")));
}

/// ts: fills the complete config for settings that predate Aiden
#[test]
fn fills_the_complete_config_for_settings_that_predate_aiden() {
    assert_eq!(
        Value::Object(config(&json!({}))),
        json!({
            "enabled": false,
            "hotkeyEnabled": true,
            "hotkeyAccelerator": "Command+Alt+A",
            "watchUncommitted": true,
            "watchUntouchedProjects": true,
            "watchConfigChanges": true,
            "pollIntervalMinutes": 30,
            "untouchedThresholdDays": 14,
            "quietHoursEnabled": false,
            "quietHoursStart": "22:00",
            "quietHoursEnd": "08:00",
            "maxNudgesPerDay": 5,
            "urgencyThreshold": 7,
            "settingsPermission": "ask"
        })
    );
}

/// ts: normalizes malformed persisted values without breaking settings reads
#[test]
fn normalizes_malformed_persisted_values_without_breaking_settings_reads() {
    let mut assistant = config(&json!({}));
    assistant.insert("hotkeyEnabled", json!("yes"));
    assistant.insert("hotkeyAccelerator", json!(""));
    assistant.insert("pollIntervalMinutes", Value::from(f64::NAN));
    assistant.insert("quietHoursStart", json!("25:00"));
    assistant.insert("settingsPermission", json!("root"));
    let mut settings = Object::new();
    settings.insert("assistant", Value::Object(assistant));

    let next = assistant_config_from(&settings);
    assert_eq!(next.get("hotkeyEnabled"), Some(&json!(true)));
    assert_eq!(next.get("hotkeyAccelerator"), Some(&json!("Command+Alt+A")));
    assert_eq!(next.get("pollIntervalMinutes"), Some(&json!(30)));
    assert_eq!(next.get("quietHoursStart"), Some(&json!("22:00")));
    assert_eq!(next.get("settingsPermission"), Some(&json!("ask")));
}
