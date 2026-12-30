//! port-of: main/services/dictation-voice-check.test.ts

use std::collections::VecDeque;

use aiden_voice::budget::{VoiceProviderResolution, VoiceSetupReason};
use aiden_voice::voice_check::{PressVoiceCheck, PressVoiceCheckDeps, VoiceResolutionCheck};

struct FakeDeps {
    answers: VecDeque<Result<VoiceProviderResolution, String>>,
    warmed: Vec<String>,
}

impl PressVoiceCheckDeps for FakeDeps {
    fn resolve(&mut self) -> Result<VoiceProviderResolution, String> {
        self.answers.pop_front().unwrap_or_else(|| Err("no answer".into()))
    }
    fn warm_local(&mut self, model_id: &str) {
        self.warmed.push(model_id.to_owned());
    }
}

fn subject(answers: Vec<Result<VoiceProviderResolution, String>>) -> PressVoiceCheck<FakeDeps> {
    PressVoiceCheck::new(FakeDeps { answers: answers.into(), warmed: Vec::new() })
}

/// ts: an on-device press warms the model it resolved
#[test]
fn on_device_press_warms_model_it_resolved() {
    let local = VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".into(), automatic: true };
    let mut check = subject(vec![Ok(local.clone())]);
    assert_eq!(check.resolve_voice().unwrap(), VoiceResolutionCheck::Ready(local));
    check.warm_up();
    assert_eq!(check.deps().warmed, vec!["parakeet-v3"]);
}

/// ts: a cloud press warms nothing
#[test]
fn cloud_press_warms_nothing() {
    let mut check = subject(vec![Ok(VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: false })]);
    check.resolve_voice().unwrap();
    check.warm_up();
    assert!(check.deps().warmed.is_empty());
}

/// ts: needs-setup maps to the setup message
#[test]
fn needs_setup_maps_to_setup_message() {
    let mut check = subject(vec![Ok(VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoLocalModel })]);
    assert_eq!(
        check.resolve_voice().unwrap(),
        VoiceResolutionCheck::NeedsSetup("Download a voice model in Settings → Voice & Speech → Voice.".into())
    );
}

/// ts: a press whose resolution throws never reuses the previous press's model
#[test]
fn press_whose_resolution_throws_never_reuses_previous_press_model() {
    let mut check = subject(vec![
        Ok(VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".into(), automatic: true }),
        Err("keychain unavailable".into()),
    ]);
    check.resolve_voice().unwrap();
    check.warm_up();
    assert!(check.resolve_voice().unwrap_err().contains("keychain"));
    check.warm_up();
    assert_eq!(check.deps().warmed, vec!["parakeet-v3"]);
}
