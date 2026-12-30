//! port-of: renderer/shared/voice-provider.test.ts

use aiden_voice::budget::{
    VoiceProviderInputs, VoiceProviderResolution, VoiceSetupReason, automatic_voice_caption, resolve_voice_provider,
    voice_setup_message,
};
use pretty_assertions::assert_eq;

fn base() -> VoiceProviderInputs {
    VoiceProviderInputs {
        explicit: None,
        local_model_id: None,
        installed_local_models: Vec::new(),
        engine_ready: true,
        has_openai_key: false,
        has_gemini_voice: false,
    }
}

/// ts: automatic prefers an installed on-device model
#[test]
fn automatic_prefers_an_installed_on_device_model() {
    let mut input = base();
    input.installed_local_models = vec!["parakeet-v3".into(), "whisper-turbo".into()];
    input.has_openai_key = true;
    assert_eq!(
        resolve_voice_provider(&input),
        VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".into(), automatic: true }
    );
}

/// ts: automatic honors the chosen local model when installed, else the first installed
#[test]
fn automatic_honors_the_chosen_local_model_when_installed_else_the_first_installed() {
    let mut input = base();
    input.local_model_id = Some("whisper-turbo".into());
    input.installed_local_models = vec!["parakeet-v3".into(), "whisper-turbo".into()];
    assert_eq!(
        resolve_voice_provider(&input),
        VoiceProviderResolution::ReadyLocal { model_id: "whisper-turbo".into(), automatic: true }
    );

    let mut fallback = base();
    fallback.local_model_id = Some("gone".into());
    fallback.installed_local_models = vec!["sense-voice".into()];
    assert_eq!(
        resolve_voice_provider(&fallback),
        VoiceProviderResolution::ReadyLocal { model_id: "sense-voice".into(), automatic: true }
    );
}

/// ts: automatic falls back to OpenAI, then Gemini, then setup
#[test]
fn automatic_falls_back_to_openai_then_gemini_then_setup() {
    let mut both = base();
    both.has_openai_key = true;
    both.has_gemini_voice = true;
    assert_eq!(
        resolve_voice_provider(&both),
        VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: true }
    );

    let mut gemini = base();
    gemini.has_gemini_voice = true;
    assert_eq!(
        resolve_voice_provider(&gemini),
        VoiceProviderResolution::ReadyCloud { provider: "gemini", automatic: true }
    );

    assert_eq!(
        resolve_voice_provider(&base()),
        VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoProvider }
    );

    let mut broken_engine = base();
    broken_engine.installed_local_models = vec!["parakeet-v3".into()];
    broken_engine.engine_ready = false;
    broken_engine.has_openai_key = true;
    assert_eq!(
        resolve_voice_provider(&broken_engine),
        VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: true }
    );
}

/// ts: an explicit choice always wins
#[test]
fn an_explicit_choice_always_wins() {
    let mut gem = base();
    gem.explicit = Some("gemini".into());
    gem.installed_local_models = vec!["parakeet-v3".into()];
    assert_eq!(
        resolve_voice_provider(&gem),
        VoiceProviderResolution::ReadyCloud { provider: "gemini", automatic: false }
    );

    let mut oai = base();
    oai.explicit = Some("openai".into());
    assert_eq!(
        resolve_voice_provider(&oai),
        VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: false }
    );

    let mut loc_no_model = base();
    loc_no_model.explicit = Some("local".into());
    loc_no_model.has_openai_key = true;
    assert_eq!(
        resolve_voice_provider(&loc_no_model),
        VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoLocalModel }
    );

    let mut loc_broken = base();
    loc_broken.explicit = Some("local".into());
    loc_broken.installed_local_models = vec!["parakeet-v3".into()];
    loc_broken.engine_ready = false;
    assert_eq!(
        resolve_voice_provider(&loc_broken),
        VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::LocalEngineUnavailable }
    );
}

/// ts: setup messages point to Settings → Voice & Speech
#[test]
fn setup_messages_point_to_settings_voice_and_speech() {
    assert_eq!(
        voice_setup_message(VoiceSetupReason::NoLocalModel),
        "Download a voice model in Settings → Voice & Speech → Voice."
    );
    assert!(voice_setup_message(VoiceSetupReason::LocalEngineUnavailable).contains("Restart Aiden"));
}

/// ts: the Automatic caption names what dictation will use
#[test]
fn the_automatic_caption_names_what_dictation_will_use() {
    let names = |id: &str| (id == "parakeet-v3").then(|| "Parakeet TDT 0.6B v3".to_owned());

    let mut loc = base();
    loc.installed_local_models = vec!["parakeet-v3".into()];
    assert_eq!(
        automatic_voice_caption(&resolve_voice_provider(&loc), names),
        "Automatic — using On-device (Parakeet TDT 0.6B v3)"
    );

    let mut gem = base();
    gem.has_gemini_voice = true;
    assert_eq!(automatic_voice_caption(&resolve_voice_provider(&gem), names), "Automatic — using Gemini");

    let mut oai = base();
    oai.has_openai_key = true;
    assert_eq!(automatic_voice_caption(&resolve_voice_provider(&oai), names), "Automatic — using OpenAI");

    assert_eq!(
        automatic_voice_caption(&resolve_voice_provider(&base()), names),
        "No voice provider yet. Download an on-device model below or add an OpenAI or Gemini key."
    );
    assert_eq!(
        automatic_voice_caption(&VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoLocalModel }, names),
        "Download an on-device model below."
    );
    assert_eq!(
        voice_setup_message(VoiceSetupReason::NoProvider),
        "Set up a voice provider in Settings → Voice & Speech → Voice."
    );
}
