//! port-of: renderer/shared/aiden-live-settings.test.ts

use aiden_json::Value;
use aiden_live::aiden_live_settings::{
    AIDEN_LIVE_DEFAULT_VOICE, AidenLiveRibbonColors, aiden_live_preferences_from_fields,
    parse_aiden_live_settings_patch,
};

/// ts: omitted Live settings read as the defaults: Puck, normal speed, Spectrum, everything on
#[test]
fn omitted_live_settings_read_as_the_defaults_puck_normal_speed_spectrum_everything_on() {
    let preferences = aiden_live_preferences_from_fields(&Default::default());
    assert_eq!(preferences.voice, AIDEN_LIVE_DEFAULT_VOICE);
    assert_eq!(preferences.speed, 1.0);
    assert_eq!(preferences.ribbon_colors, AidenLiveRibbonColors::Spectrum);
    assert!(preferences.chat_access);
    assert!(!preferences.chat_access_notice_shown);
    assert!(preferences.voice_approvals);
    assert!(preferences.app_control);
}

/// ts: a stored value outside the offered choices falls back for that field only
#[test]
fn a_stored_value_outside_the_offered_choices_falls_back_for_that_field_only() {
    let mut object = aiden_json::Object::new();
    object.insert("aidenLiveVoice", Value::from("NotAVoice"));
    object.insert("aidenLiveSpeed", Value::from(3.0));
    object.insert("aidenLiveRibbonColors", Value::from("accent"));
    object.insert("aidenLiveChatAccess", Value::from(false));
    let preferences = aiden_live::aiden_live_settings::aiden_live_preferences(Some(&object));
    assert_eq!(preferences.voice, "Puck");
    assert_eq!(preferences.speed, 1.0);
    assert_eq!(preferences.ribbon_colors, AidenLiveRibbonColors::Accent);
    assert!(!preferences.chat_access);
}

/// ts: a settings patch keeps valid Live fields and refuses wrong ones
#[test]
fn a_settings_patch_keeps_valid_live_fields_and_refuses_wrong_ones() {
    let patch = Value::from(serde_json::json!({
        "aidenLiveVoice": "Kore", "aidenLiveSpeed": 1.5, "aidenLiveAppControl": false, "other": 1
    }));
    let parsed = parse_aiden_live_settings_patch(patch.as_object().unwrap()).unwrap();
    let object = parsed.to_object();
    assert_eq!(object.len(), 3);
    assert_eq!(object.get("aidenLiveVoice").and_then(Value::as_str), Some("Kore"));
    assert_eq!(object.get("aidenLiveSpeed").and_then(Value::as_f64), Some(1.5));
    assert_eq!(object.get("aidenLiveAppControl").and_then(Value::as_bool), Some(false));
    assert!(parse_aiden_live_settings_patch(&aiden_json::Object::new()).unwrap().to_object().is_empty());
    for payload in [
        serde_json::json!({ "aidenLiveVoice": "kore" }),
        serde_json::json!({ "aidenLiveSpeed": 1.1 }),
        serde_json::json!({ "aidenLiveSpeed": "1.5" }),
        serde_json::json!({ "aidenLiveRibbonColors": "rainbow" }),
        serde_json::json!({ "aidenLiveChatAccess": "yes" }),
    ] {
        let value = Value::from(payload);
        let error = parse_aiden_live_settings_patch(value.as_object().unwrap()).unwrap_err();
        assert!(error.contains("Aiden Live"), "{error}");
    }
}
