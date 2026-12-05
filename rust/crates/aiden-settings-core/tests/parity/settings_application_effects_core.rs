//! port-of: main/services/settings-application-effects-core.test.ts

use aiden_core::Platform;
use aiden_json::{Value, json};
use aiden_settings_core::effects::{SettingsEffect, settings_application_effects};
use aiden_settings_core::patch::parse_settings_patch;

/// The effects a saved patch runs, as the TS `calls` recorder lists them. The patch goes
/// through the Settings parser first, as the handler does.
fn calls(patch: Value) -> Vec<&'static str> {
    let parsed = parse_settings_patch(Some(&patch), Platform::MacOs).unwrap();
    settings_application_effects(&parsed).into_iter().map(SettingsEffect::name).collect()
}

/// ts: choosing an on-device model or provider loads it ahead of dictation
#[test]
fn choosing_on_device_model_preloads() {
    for patch in [
        json!({"localVoiceModel": "parakeet-v3"}),
        json!({"voiceProvider": "local"}),
        json!({"localVoicePreload": true}),
    ] {
        assert!(calls(patch.clone()).contains(&"preloadLocalVoice"), "{patch:?}");
    }
}

/// ts: switching back to Automatic loads the on-device model too
#[test]
fn automatic_preloads_too() {
    assert!(calls(json!({"voiceProvider": null})).contains(&"preloadLocalVoice"));
}

/// ts: unrelated changes and turning Load in advance off load nothing
#[test]
fn unrelated_changes_load_nothing() {
    for patch in [
        json!({"localVoicePreload": false}),
        json!({"voiceTrimSilence": false}),
        json!({"localVoiceIdleUnloadMinutes": 5}),
    ] {
        assert!(!calls(patch.clone()).contains(&"preloadLocalVoice"), "{patch:?}");
    }
}

/// ts: a new idle period restarts the unload countdown
#[test]
fn new_idle_period_reconfigures() {
    assert!(calls(json!({"localVoiceIdleUnloadMinutes": 60})).contains(&"reconfigureIdleUnload"));
}

/// ts: changing dictation History settings prunes it at once; other changes leave it alone
#[test]
fn dictation_history_prunes() {
    for patch in [json!({"dictationHistoryRetention": "off"}), json!({"dictationHistoryAudio": "none"})] {
        assert!(calls(patch.clone()).contains(&"applyDictationHistory"), "{patch:?}");
    }
    assert!(!calls(json!({"dictationSounds": true})).contains(&"applyDictationHistory"));
}
