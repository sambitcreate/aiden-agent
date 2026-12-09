//! port-of: main/services/local-voice-preload.test.ts

use std::collections::VecDeque;

use aiden_json::{Object, json};
use aiden_voice::budget::{VoiceProviderResolution, VoiceSetupReason};
use aiden_voice::local_speech::preload::{LocalVoicePreloadDeps, LocalVoicePreloader, local_voice_preload_relevant};

struct FakePreloadDeps {
    enabled: bool,
    has_local_model: bool,
    resolutions: VecDeque<VoiceProviderResolution>,
    warmed: Vec<String>,
    logged: Vec<String>,
    resolves: usize,
    fail_model: Option<String>,
}

impl FakePreloadDeps {
    fn new(resolutions: Vec<VoiceProviderResolution>) -> Self {
        Self {
            enabled: true,
            has_local_model: true,
            resolutions: resolutions.into(),
            warmed: Vec::new(),
            logged: Vec::new(),
            resolves: 0,
            fail_model: None,
        }
    }
}

impl LocalVoicePreloadDeps for FakePreloadDeps {
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn has_local_model(&self) -> bool {
        self.has_local_model
    }
    fn resolve(&mut self) -> Result<VoiceProviderResolution, String> {
        self.resolves += 1;
        self.resolutions.pop_front().ok_or_else(|| "no answer".into())
    }
    fn warm(&mut self, model_id: &str) -> Result<(), String> {
        self.warmed.push(model_id.to_owned());
        if self.fail_model.as_deref() == Some(model_id) {
            return Err("model files corrupt".into());
        }
        Ok(())
    }
    fn log(&mut self, message: &str, error: &str) {
        self.logged.push(format!("{message}: {error}"));
    }
}

fn local(id: &str) -> VoiceProviderResolution {
    VoiceProviderResolution::ReadyLocal { model_id: id.into(), automatic: true }
}

fn obj(v: aiden_json::Value) -> Object {
    v.as_object().cloned().unwrap()
}

/// ts: the model voice would use is loaded ahead of the first dictation
#[test]
fn model_voice_would_use_is_loaded_ahead_of_first_dictation() {
    let mut preloader = LocalVoicePreloader::new(FakePreloadDeps::new(vec![local("parakeet-v3")]));
    preloader.request();
    assert_eq!(preloader.deps().warmed, vec!["parakeet-v3"]);
}

/// ts: nothing loads when Load in advance is off, without even resolving the provider
#[test]
fn nothing_loads_when_load_in_advance_is_off() {
    let mut deps = FakePreloadDeps::new(vec![local("parakeet-v3")]);
    deps.enabled = false;
    let mut preloader = LocalVoicePreloader::new(deps);
    preloader.request();
    assert!(preloader.deps().warmed.is_empty());
    assert_eq!(preloader.deps().resolves, 0);
}

/// ts: a Mac with no on-device model never resolves a provider
#[test]
fn mac_with_no_on_device_model_never_resolves_provider() {
    let mut deps = FakePreloadDeps::new(vec![local("parakeet-v3")]);
    deps.has_local_model = false;
    let mut preloader = LocalVoicePreloader::new(deps);
    preloader.request();
    assert!(preloader.deps().warmed.is_empty());
    assert_eq!(preloader.deps().resolves, 0);
}

/// ts: a cloud provider or an unfinished setup loads nothing
#[test]
fn cloud_provider_or_unfinished_setup_loads_nothing() {
    let mut preloader = LocalVoicePreloader::new(FakePreloadDeps::new(vec![
        VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: false },
        VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoLocalModel },
    ]));
    preloader.request();
    preloader.request();
    assert!(preloader.deps().warmed.is_empty());
}

/// ts: changes during a load coalesce into one more pass that loads the latest choice
#[test]
fn changes_during_load_coalesce_into_one_more_pass() {
    let mut preloader =
        LocalVoicePreloader::new(FakePreloadDeps::new(vec![local("parakeet-v3"), local("whisper-small")]));
    preloader.request();
    preloader.request_while_running();
    preloader.request_while_running();
    preloader.finish_inflight_and_drain();
    assert_eq!(preloader.deps().warmed, vec!["parakeet-v3", "whisper-small"]);
}

/// ts: a failed load is logged and does not stop the next request
#[test]
fn failed_load_is_logged_and_does_not_stop_next_request() {
    let mut deps = FakePreloadDeps::new(vec![local("broken"), local("parakeet-v3")]);
    deps.fail_model = Some("broken".into());
    let mut preloader = LocalVoicePreloader::new(deps);
    preloader.request();
    preloader.request();
    assert_eq!(preloader.deps().warmed, vec!["broken", "parakeet-v3"]);
    assert_eq!(preloader.deps().logged.len(), 1);
}

/// ts: only changes that can move the chosen model ask for a preload
#[test]
fn only_changes_that_can_move_chosen_model_ask_for_preload() {
    assert!(local_voice_preload_relevant(&obj(json!({ "localVoiceModel": "parakeet-v3" }))));
    assert!(local_voice_preload_relevant(&obj(json!({ "voiceProvider": "local" }))));
    assert!(local_voice_preload_relevant(&obj(json!({ "localVoicePreload": true }))));
    assert!(!local_voice_preload_relevant(&obj(json!({ "localVoicePreload": false }))));
    assert!(!local_voice_preload_relevant(&obj(json!({ "voiceTrimSilence": false }))));
}
