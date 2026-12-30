//! port-of: main/handlers/settings-patch.test.ts

use aiden_core::Platform;
use aiden_json::{Value, json};
use aiden_settings_core::patch::{ParsedSettingsPatch, SettingsPatchError, parse_settings_patch};

fn parse(patch: Value) -> Result<ParsedSettingsPatch, SettingsPatchError> {
    parse_settings_patch(Some(&patch), Platform::MacOs)
}

fn parse_on(patch: Value, platform: Platform) -> Result<ParsedSettingsPatch, SettingsPatchError> {
    parse_settings_patch(Some(&patch), platform)
}

fn settings(patch: Value) -> Value {
    Value::Object(parse(patch).unwrap().settings)
}

fn message(patch: Value) -> String {
    parse(patch).unwrap_err().0
}

/// ts: rejects a patch that is not an object
#[test]
fn rejects_non_object() {
    assert_eq!(parse_settings_patch(None, Platform::MacOs).unwrap_err().0, "Invalid settings patch.");
    for patch in [Value::Null, json!("x"), json!(1), json!(true)] {
        assert_eq!(message(patch), "Invalid settings patch.");
    }
}

/// ts: an empty patch changes nothing
#[test]
fn empty_patch_changes_nothing() {
    assert_eq!(parse(json!({})).unwrap(), ParsedSettingsPatch::default());
}

/// ts: copies valid simple fields
#[test]
fn copies_valid_simple_fields() {
    let patch = json!({
        "remoteAppControlsEnabled": true,
        "appControlPolicy": "ask",
        "lastProviderId": "openai",
        "lastModel": "gpt-x",
        "exaEnabled": false,
        "voiceModel": "voice-a",
        "localVoiceModel": "local-a",
        "shortcutEnabled": true,
        "shortcutAccelerator": "Alt+Space",
        "dictationEnabled": true,
        "dictationSilenceStop": false,
        "dictationCleanup": true,
        "dictationSounds": false,
        "showLocalModelReasoning": true,
        "compactionEngine": "vcc",
        "longPromptCacheRetention": true,
        "cacheWarmingEnabled": false,
        "usageLimitWaitHours": 12,
        "botMessaging": true,
        "childChats": false,
        "spendingLimits": { "chatUsd": 2.5 },
        "memoryEnabled": false,
        "computerUseAlwaysAllow": true,
        "aidenLiveEnabled": true,
        "aidenLiveButtonVisible": false,
        "quickChatDefaultPersistence": "ephemeral",
        "quickChatKeepOpenOnBlur": true,
        "botBubblesEnabled": false,
        "botBubblesFloatOverApps": true,
        "notificationPreviews": false,
        "skillsEnabled": true,
        "dictationAccelerator": "F5",
        "chatTitleProviderId": "chat-model"
    });
    assert_eq!(settings(patch.clone()), patch);
}

/// ts: silently ignores a wrong type on lenient fields
#[test]
fn ignores_wrong_type_on_lenient_fields() {
    let parsed = settings(json!({
        "lastProviderId": 1,
        "lastModel": null,
        "lastWorkspaceId": 7,
        "exaEnabled": "yes",
        "voiceModel": false,
        "localVoiceModel": 2,
        "shortcutEnabled": "on",
        "shortcutAccelerator": true,
        "dictationEnabled": 0,
        "dictationSilenceStop": "no",
        "dictationCleanup": 1,
        "dictationSounds": [],
        "showLocalModelReasoning": {},
        "memoryEnabled": "true",
        "dictationAccelerator": false,
        "chatTitleProviderId": "someone-else"
    }));
    assert_eq!(parsed, json!({}));
}

/// ts: throws a field-specific error on a wrong type for strict fields
#[test]
fn strict_fields_throw_field_specific_errors() {
    let cases: [(&str, Value, &str); 20] = [
        ("remoteAppControlsEnabled", json!("yes"), "Invalid paired controls setting."),
        ("appControlPolicy", json!("always"), "Invalid app controls policy."),
        ("compactionEngine", json!("other"), "Invalid compaction engine."),
        ("longPromptCacheRetention", json!(1), "Invalid prompt cache lifetime setting."),
        ("cacheWarmingEnabled", json!("no"), "Invalid cache warming setting."),
        ("usageLimitWaitHours", json!(5), "Invalid usage limit wait setting."),
        ("botRoutinesGoAhead", json!(true), "Invalid Bot routines setting."),
        ("approvalMode", json!("sometimes"), "Invalid approval mode."),
        ("botMessaging", json!("on"), "Invalid Bot messaging setting."),
        ("childChats", json!(0), "Invalid started chats setting."),
        ("spendingLimits", json!({ "chatUsd": -1 }), "Invalid spending limits."),
        ("computerUseAlwaysAllow", Value::Null, "Invalid Computer Use setting."),
        ("aidenLiveEnabled", json!("x"), "Invalid Aiden Live setting."),
        ("aidenLiveButtonVisible", json!(1), "Invalid Aiden Live setting."),
        ("quickChatDefaultPersistence", json!("forever"), "Invalid Quick Chat default mode."),
        ("quickChatKeepOpenOnBlur", json!("x"), "Invalid Quick Chat blur setting."),
        ("botBubblesEnabled", json!(1), "Invalid Bot bubbles setting."),
        ("botBubblesFloatOverApps", json!("x"), "Invalid Bot bubbles setting."),
        ("notificationPreviews", json!("no"), "Invalid notification previews setting."),
        ("skillsEnabled", json!("x"), "Invalid skills enabled setting."),
    ];
    for (key, value, expected) in cases {
        let mut patch = aiden_json::Object::new();
        patch.insert(key, value);
        assert_eq!(message(Value::Object(patch)), expected, "{key}");
    }
}

/// ts: with several invalid fields the first one checked is reported
#[test]
fn first_invalid_field_is_reported() {
    assert_eq!(
        message(json!({"skillsEnabled": "x", "remoteAppControlsEnabled": "x"})),
        "Invalid paired controls setting."
    );
    assert_eq!(
        message(json!({"childChats": 1, "botMessaging": 1, "cacheWarmingEnabled": 1})),
        "Invalid cache warming setting."
    );
    assert_eq!(message(json!({"childChats": 1, "botMessaging": 1})), "Invalid Bot messaging setting.");
    assert_eq!(
        message(json!({"botBubblesEnabled": 1, "quickChatKeepOpenOnBlur": 1, "aidenLiveEnabled": 1})),
        "Invalid Aiden Live setting."
    );
    assert_eq!(message(json!({"computerUseAlwaysAllow": 1, "spendingLimits": "x"})), "Invalid spending limits.");
    assert_eq!(message(json!({"skillsEnabled": 1, "botBubblesFloatOverApps": 1})), "Invalid Bot bubbles setting.");
}

/// ts: lastWorkspaceId is kept only when short and free of NUL
#[test]
fn last_workspace_id_bounds() {
    let ok = "w".repeat(256);
    assert_eq!(settings(json!({"lastWorkspaceId": ok.clone()})), json!({"lastWorkspaceId": ok}));
    assert_eq!(settings(json!({"lastWorkspaceId": "w".repeat(257)})), json!({}));
    assert_eq!(settings(json!({"lastWorkspaceId": "a\u{0}b"})), json!({}));
}

/// ts: the legacy Bot routines switch can only be turned off
#[test]
fn legacy_bot_routines_only_off() {
    assert_eq!(settings(json!({"botRoutinesGoAhead": false})), json!({"botRoutinesGoAhead": false}));
    assert_eq!(message(json!({"botRoutinesGoAhead": "false"})), "Invalid Bot routines setting.");
}

/// ts: Apple Foundation Models titles are accepted only on macOS
#[test]
fn apple_foundation_models_only_on_macos() {
    let afm = json!({"chatTitleProviderId": "apple-foundation-models"});
    assert_eq!(Value::Object(parse_on(afm.clone(), Platform::MacOs).unwrap().settings), afm);
    assert_eq!(Value::Object(parse_on(afm, Platform::Linux).unwrap().settings), json!({}));
    let auto = json!({"chatTitleProviderId": "automatic"});
    assert_eq!(Value::Object(parse_on(auto.clone(), Platform::Linux).unwrap().settings), auto);
}

/// ts: dictation History settings accept only the offered choices
#[test]
fn dictation_history_choices() {
    let both = json!({"dictationHistoryRetention": "30d", "dictationHistoryAudio": "all"});
    assert_eq!(settings(both.clone()), both);
    assert_eq!(settings(json!({"dictationHistoryRetention": "off"})), json!({"dictationHistoryRetention": "off"}));
    assert!(message(json!({"dictationHistoryRetention": "365d"})).contains("retention"));
    assert!(message(json!({"dictationHistoryRetention": 7})).contains("retention"));
    assert!(message(json!({"dictationHistoryAudio": "some"})).contains("audio"));
}

/// ts: reports whether the approval mode is being changed
#[test]
fn reports_approval_mode_change() {
    let parsed = parse(json!({"approvalMode": "never"})).unwrap();
    assert!(parsed.approval_mode_changed);
    assert_eq!(parsed.settings.get("approvalMode"), Some(&json!("never")));
    assert!(!parse(json!({"approvalChangesSeen": true})).unwrap().approval_mode_changed);
}

/// ts: the dictation vocabulary is cleaned into a bounded list of unique words
#[test]
fn dictation_vocabulary_cleaned() {
    let parsed = settings(json!({"dictationVocabulary": [" Aiden ", "aiden", 3, "", "Kubernetes"]}));
    assert_eq!(parsed.get("dictationVocabulary"), Some(&json!(["Aiden", "Kubernetes"])));
    assert_eq!(settings(json!({"dictationVocabulary": "Aiden"})).get("dictationVocabulary"), Some(&json!([])));
}
