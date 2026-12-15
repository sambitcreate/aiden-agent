//! port-of: renderer/shared/voice-preferences.test.ts

use aiden_json::{Object, Value, json};
use aiden_settings_core::subparsers::{VoiceProviderPatch, parse_voice_preference_patch, parse_voice_provider_patch};
use aiden_tts::{local_voice_preload_enabled, voice_trim_silence_enabled};
use pretty_assertions::assert_eq;

fn preferences(patch: &Value) -> Value {
    Value::Object(parse_voice_preference_patch(patch.as_object().unwrap()))
}

fn provider(patch: &Value) -> VoiceProviderPatch {
    parse_voice_provider_patch(patch.as_object().unwrap())
}

/// ts: valid voice preferences pass and invalid shapes are dropped
#[test]
fn valid_voice_preferences_pass_and_invalid_shapes_are_dropped() {
    let empty = Value::Object(Object::new());
    let valid = json!({ "voiceLanguage": "de", "voiceTranslateToEnglish": true, "voiceTrimSilence": false });
    assert_eq!(preferences(&valid), valid);
    assert_eq!(
        preferences(&json!({ "voiceLanguage": "klingon!", "voiceTranslateToEnglish": "yes", "voiceTrimSilence": 0 })),
        empty
    );
    assert_eq!(preferences(&json!({ "localVoicePreload": false })), json!({ "localVoicePreload": false }));
    assert_eq!(preferences(&json!({ "localVoicePreload": "off" })), empty);
    assert_eq!(preferences(&json!({ "unrelated": 1 })), empty);
}

/// ts: trim silence defaults on
#[test]
fn trim_silence_defaults_on() {
    assert!(voice_trim_silence_enabled(None));
    assert!(!voice_trim_silence_enabled(Some(false)));
}

/// ts: loading the on-device model in advance defaults on
#[test]
fn loading_the_on_device_model_in_advance_defaults_on() {
    assert!(local_voice_preload_enabled(None));
    assert!(!local_voice_preload_enabled(Some(false)));
}

/// ts: a null voice provider clears the explicit choice; unknown values are ignored
#[test]
fn a_null_voice_provider_clears_the_explicit_choice_unknown_values_are_ignored() {
    assert_eq!(provider(&json!({ "voiceProvider": "local" })), VoiceProviderPatch::Set("local"));
    assert_eq!(provider(&json!({ "voiceProvider": null })), VoiceProviderPatch::Automatic);
    assert_eq!(provider(&json!({ "voiceProvider": "whisper" })), VoiceProviderPatch::Unchanged);
    assert_eq!(provider(&json!({})), VoiceProviderPatch::Unchanged);
}
