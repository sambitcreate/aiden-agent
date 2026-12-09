//! port-of: renderer/shared/dictation-preferences.test.ts

use aiden_json::{Object, json};
use aiden_voice::preferences::{
    DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES, DictationActivationMode, DictationLinuxPasteMethod,
    local_voice_idle_unload_ms, parse_dictation_preference_patch, resolve_dictation_activation_mode,
    resolve_dictation_linux_paste_method,
};

fn obj(v: aiden_json::Value) -> Object {
    v.as_object().cloned().unwrap()
}

/// ts: older hold-to-talk settings keep their behavior without an activation mode
#[test]
fn older_hold_to_talk_settings_keep_behavior_without_activation_mode() {
    assert_eq!(
        resolve_dictation_activation_mode(&obj(json!({ "dictationHoldToTalk": true })), true),
        DictationActivationMode::Hold
    );
    assert_eq!(resolve_dictation_activation_mode(&Object::new(), true), DictationActivationMode::Toggle);
}

/// ts: hybrid applies only when the shortcut can report releases
#[test]
fn hybrid_applies_only_when_shortcut_can_report_releases() {
    let hybrid = obj(json!({ "dictationHoldToTalk": true, "dictationActivationMode": "hybrid" }));
    assert_eq!(resolve_dictation_activation_mode(&hybrid, true), DictationActivationMode::Hybrid);
    assert_eq!(resolve_dictation_activation_mode(&hybrid, false), DictationActivationMode::Toggle);
    assert_eq!(
        resolve_dictation_activation_mode(
            &obj(json!({ "dictationHoldToTalk": false, "dictationActivationMode": "hybrid" })),
            true
        ),
        DictationActivationMode::Toggle
    );
    assert_eq!(
        resolve_dictation_activation_mode(
            &obj(json!({ "dictationHoldToTalk": true, "dictationActivationMode": "chord" })),
            true
        ),
        DictationActivationMode::Hold
    );
}

/// ts: idle unload uses the default period, honors 'never', and rejects bad values
#[test]
fn idle_unload_uses_default_period_honors_never_and_rejects_bad_values() {
    assert_eq!(DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES, 10);
    assert_eq!(local_voice_idle_unload_ms(None), Some(DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES * 60_000));
    assert_eq!(local_voice_idle_unload_ms(Some(&json!(0))), None);
    assert_eq!(local_voice_idle_unload_ms(Some(&json!(2))), Some(120_000));
    assert_eq!(local_voice_idle_unload_ms(Some(&json!(-1))), Some(DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES * 60_000));
    assert_eq!(local_voice_idle_unload_ms(Some(&json!(1.5))), Some(DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES * 60_000));
}

/// ts: choosing a mode also decides whether the shortcut must report releases
#[test]
fn choosing_mode_also_decides_whether_shortcut_must_report_releases() {
    assert_eq!(
        parse_dictation_preference_patch(&obj(json!({ "dictationActivationMode": "hybrid" }))).unwrap(),
        obj(json!({ "dictationActivationMode": "hybrid", "dictationHoldToTalk": true }))
    );
    assert_eq!(
        parse_dictation_preference_patch(&obj(json!({
            "dictationActivationMode": "toggle",
            "dictationHoldToTalk": true
        })))
        .unwrap(),
        obj(json!({ "dictationActivationMode": "toggle", "dictationHoldToTalk": false }))
    );
    assert_eq!(
        parse_dictation_preference_patch(&obj(json!({ "dictationHoldToTalk": true }))).unwrap(),
        obj(json!({ "dictationHoldToTalk": true }))
    );
    assert_eq!(parse_dictation_preference_patch(&obj(json!({ "lastModel": "x" }))).unwrap(), Object::new());
}

/// ts: invalid activation or idle values are rejected rather than dropped
#[test]
fn invalid_activation_or_idle_values_are_rejected_rather_than_dropped() {
    assert!(parse_dictation_preference_patch(&obj(json!({ "dictationActivationMode": "double-tap" }))).is_err());
    assert!(parse_dictation_preference_patch(&obj(json!({ "localVoiceIdleUnloadMinutes": -5 }))).is_err());
    assert_eq!(
        parse_dictation_preference_patch(&obj(json!({ "localVoiceIdleUnloadMinutes": 0 }))).unwrap(),
        obj(json!({ "localVoiceIdleUnloadMinutes": 0 }))
    );
}

/// ts: the Linux paste method defaults to Ctrl+V and rejects unknown methods
#[test]
fn linux_paste_method_defaults_to_ctrl_v_and_rejects_unknown_methods() {
    assert_eq!(resolve_dictation_linux_paste_method(None), DictationLinuxPasteMethod::Auto);
    assert_eq!(resolve_dictation_linux_paste_method(Some(&json!("xdotool"))), DictationLinuxPasteMethod::Auto);
    assert_eq!(resolve_dictation_linux_paste_method(Some(&json!("type"))), DictationLinuxPasteMethod::Type);
    assert_eq!(
        parse_dictation_preference_patch(&obj(json!({ "dictationLinuxPasteMethod": "shift-insert" }))).unwrap(),
        obj(json!({ "dictationLinuxPasteMethod": "shift-insert" }))
    );
    let err =
        parse_dictation_preference_patch(&obj(json!({ "dictationLinuxPasteMethod": "middle-click" }))).unwrap_err();
    assert!(err.contains("Linux paste method"), "got: {err}");
    assert!(parse_dictation_preference_patch(&obj(json!({ "dictationLinuxPasteMethod": null }))).is_err());
}
