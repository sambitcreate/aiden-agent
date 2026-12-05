//! Rust-only behavior tests for `SettingsService`, `OnboardingService` and `ProfileService` over
//! real stores in a temp profile.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

mod support;

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingProvider, OnboardingReadiness, SatisfiedStep};
use aiden_settings_service::{
    ControlsSnapshot, OnboardingService, ProfileService, SettingsEffects, SettingsServiceError,
};
use aiden_theme::{AppearanceConfig, BusySend, WorkDetails};

use support::Profile;

#[derive(Default)]
struct Recorder(Mutex<Vec<&'static str>>);

impl SettingsEffects for Recorder {
    fn publish_controls(&self) {
        self.0.lock().unwrap().push("publishControls");
    }
    fn publish_appearance(&self, _: &aiden_settings_core::AppSettings) {
        self.0.lock().unwrap().push("publishAppearance");
    }
}

#[test]
fn unknown_keys_survive_a_write() {
    let profile = Profile::new();
    profile.write_settings(json!({"settings": {"futureKey": {"nested": [1, 2]}, "lastModel": "a", "telegramEnabled": true}, "otherTop": 1}));
    let service = profile.settings_service(Arc::new(aiden_settings_service::NoEffects));
    service.set(&json!({"lastModel": "b", "exaEnabled": true})).unwrap();
    let doc = profile.read_settings();
    assert_eq!(doc.get("otherTop"), Some(&json!(1)));
    let settings = doc.get("settings").unwrap();
    assert_eq!(settings.get("futureKey"), Some(&json!({"nested": [1, 2]})));
    assert_eq!(settings.get("telegramEnabled"), Some(&json!(true)));
    assert_eq!(settings.get("lastModel"), Some(&json!("b")));
    let keys: Vec<&str> = settings.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["futureKey", "lastModel", "telegramEnabled", "exaEnabled"], "keys stay in place, new ones last");
}

#[test]
fn an_invalid_patch_writes_nothing() {
    let profile = Profile::new();
    profile.write_settings(json!({"settings": {"lastModel": "a"}}));
    let service = profile.settings_service(Arc::new(aiden_settings_service::NoEffects));
    let error = service.set(&json!({"lastModel": "b", "approvalMode": "sometimes"})).unwrap_err();
    assert!(matches!(error, SettingsServiceError::Invalid(ref m) if m == "Invalid approval mode."));
    assert_eq!(profile.read_settings(), json!({"settings": {"lastModel": "a"}}));
}

#[test]
fn a_new_chat_model_without_a_level_clears_the_level() {
    let profile = Profile::new();
    profile.write_settings(
        json!({"settings": {"lastProviderId": "openai", "lastModel": "a", "lastThinkingLevel": "high"}}),
    );
    let service = profile.settings_service(Arc::new(aiden_settings_service::NoEffects));
    service.set(&json!({"lastModel": "a"})).unwrap();
    assert_eq!(service.get().unwrap().last_thinking_level.as_deref(), Some("high"), "same model keeps it");
    service.set(&json!({"lastModel": "b"})).unwrap();
    assert_eq!(service.get().unwrap().last_thinking_level, None);
    service.set(&json!({"lastModel": "c", "lastThinkingLevel": "low"})).unwrap();
    assert_eq!(service.get().unwrap().last_thinking_level.as_deref(), Some("low"));
    service.set(&json!({"lastThinkingLevel": null})).unwrap();
    assert_eq!(service.get().unwrap().last_thinking_level, None);
}

#[test]
fn voice_provider_null_removes_the_stored_choice() {
    let profile = Profile::new();
    profile.write_settings(json!({"settings": {"voiceProvider": "openai"}}));
    let service = profile.settings_service(Arc::new(aiden_settings_service::NoEffects));
    service.set(&json!({"voiceProvider": null})).unwrap();
    assert_eq!(profile.read_settings(), json!({"settings": {}}));
}

#[test]
fn approval_mode_change_is_reported_only_when_the_value_changes() {
    let profile = Profile::new();
    let service = profile.settings_service(Arc::new(aiden_settings_service::NoEffects));
    assert!(service.set_approval_mode("ask").unwrap().approval_mode_changed);
    assert!(!service.set_approval_mode("ask").unwrap().approval_mode_changed);
    assert_eq!(service.get().unwrap().approval_mode.as_deref(), Some("ask"));
}

#[test]
fn appearance_preview_and_save_reach_the_controls_broadcast() {
    let profile = Profile::new();
    let recorder = Arc::new(Recorder::default());
    let service = profile.settings_service(recorder.clone());
    let seen = Arc::new(Mutex::new(Vec::<ControlsSnapshot>::new()));
    let sink = seen.clone();
    service.controls().subscribe(move |s| sink.lock().unwrap().push(*s));

    let steer = AppearanceConfig { busy_send_behavior: BusySend::Steer, ..AppearanceConfig::default() };
    service.preview_appearance(&steer.to_value()).unwrap();
    assert!(service.get_appearance_state().unwrap().pending);
    assert_eq!(seen.lock().unwrap().last().unwrap().busy_send_behavior, BusySend::Steer);

    service.set_appearance(&steer).unwrap();
    let state = service.get_appearance_state().unwrap();
    assert!(!state.pending);
    assert_eq!(state.appearance.busy_send_behavior, BusySend::Steer);
    assert_eq!(seen.lock().unwrap().len(), 1, "the same controls are not sent twice");

    let verbose = AppearanceConfig { work_details: WorkDetails::Verbose, ..steer };
    service.set_appearance(&verbose).unwrap();
    assert_eq!(seen.lock().unwrap().last().unwrap().work_details, WorkDetails::Verbose);
    assert_eq!(
        *recorder.0.lock().unwrap(),
        ["publishAppearance", "publishControls", "publishAppearance", "publishControls"]
    );
}

#[test]
fn an_invalid_preview_is_refused() {
    let profile = Profile::new();
    let service = profile.settings_service(Arc::new(aiden_settings_service::NoEffects));
    assert!(service.preview_appearance(&json!({"version": 1, "mode": "neon"})).is_err());
    assert!(!service.get_appearance_state().unwrap().pending);
}

#[test]
fn a_deferred_profile_refuses_writes() {
    let profile = Profile::new();
    let stores = profile.stores_unmigrated();
    let service = aiden_settings_service::SettingsService::new(
        stores,
        aiden_core::Platform::Linux,
        Arc::new(aiden_settings_service::NoEffects),
    );
    let error = service.set(&json!({"lastModel": "b"})).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Config migration is deferred; fix ~/.aiden/config.json and restart before changing settings."
    );
}

#[test]
fn onboarding_progresses_defers_and_completes_on_readiness() {
    let profile = Profile::new();
    let stores = profile.stores();
    let onboarding = OnboardingService::new(stores.clone());
    let names = ProfileService::new(stores);
    assert_eq!(onboarding.state().unwrap().outcome, OnboardingOutcome::Incomplete);
    assert_eq!(names.set_name("  Ada \t Lovelace ").unwrap(), "Ada Lovelace");
    assert!(names.ready().unwrap());

    let providers =
        [OnboardingProvider { id: "lmstudio".into(), models: vec!["qwen".into()], needs_key: false, has_key: None }];
    let ready = OnboardingReadiness {
        profile_ready: true,
        provider_ready: true,
        selected_provider_id: Some("lmstudio".into()),
    };
    onboarding.record_progress(&ready).unwrap();
    let snapshot = onboarding.snapshot(true, &providers).unwrap();
    assert!(snapshot.provider_ready);
    assert_eq!(snapshot.state.last_satisfied_step, SatisfiedStep::Provider);

    let not_ready = OnboardingReadiness { provider_ready: false, ..ready.clone() };
    assert!(onboarding.complete(&not_ready).is_err());
    assert_eq!(onboarding.complete(&ready).unwrap().outcome, OnboardingOutcome::Completed);
    // The provider disappears: completed reads as incomplete again.
    assert_eq!(onboarding.snapshot(true, &[]).unwrap().state.outcome, OnboardingOutcome::Incomplete);

    onboarding.defer(&ready).unwrap();
    assert_eq!(onboarding.state().unwrap().outcome, OnboardingOutcome::Deferred);
    onboarding.reopen().unwrap();
    assert_eq!(onboarding.state().unwrap().outcome, OnboardingOutcome::Incomplete);
    let doc = profile.read_settings();
    assert_eq!(doc.get("settings").unwrap().get("profileName"), Some(&Value::from("Ada Lovelace")));
}
