//! port-of: renderer/shared/voice-language.test.ts

use aiden_tts::{
    EffectiveLanguage, LanguageCapableModel, VoiceTask, effective_language, effective_task, normalize_language_intent,
    normalize_language_intent_value,
};
use aiden_voice::transcription::cloud_language_hint;
use pretty_assertions::assert_eq;
use serde_json::json;

fn model<'a>(languages: &'a [&'a str], auto_detect: bool, translate_to_english: bool) -> LanguageCapableModel<'a> {
    LanguageCapableModel { languages, auto_detect, translate_to_english }
}

/// ts: auto lets detecting models choose and pins the rest
#[test]
fn auto_lets_detecting_models_choose_and_pins_the_rest() {
    let parakeet_v3 = model(&["en", "de", "fr", "uk"], true, false);
    let canary = model(&["en", "de", "es", "fr"], false, true);
    let french_only = model(&["fr"], false, false);

    assert_eq!(effective_language(&parakeet_v3, Some("auto")), EffectiveLanguage { language: None, fallback: None });
    assert_eq!(
        effective_language(&canary, Some("auto")),
        EffectiveLanguage { language: Some("en".into()), fallback: None }
    );
    assert_eq!(
        effective_language(&french_only, Some("auto")),
        EffectiveLanguage { language: Some("fr".into()), fallback: None }
    );
    assert_eq!(effective_language(&parakeet_v3, None), EffectiveLanguage { language: None, fallback: None });
}

/// ts: supported intents pass through; aliases map to the model's code
#[test]
fn supported_intents_pass_through_aliases_map_to_the_models_code() {
    let canary = model(&["en", "de", "es", "fr"], false, true);
    let whisper = model(&["en", "no", "tl", "he", "id", "zh", "yue"], true, false);

    assert_eq!(
        effective_language(&canary, Some("de")),
        EffectiveLanguage { language: Some("de".into()), fallback: None }
    );
    for (intent, expected) in [("nb", "no"), ("fil", "tl"), ("iw", "he"), ("in", "id"), ("zh-tw", "zh")] {
        assert_eq!(
            effective_language(&whisper, Some(intent)),
            EffectiveLanguage { language: Some(expected.into()), fallback: None }
        );
    }
}

/// ts: unsupported intents fall back and say so
#[test]
fn unsupported_intents_fall_back_and_say_so() {
    let parakeet_v2 = model(&["en"], false, false);
    let parakeet_v3 = model(&["en", "de", "fr", "uk"], true, false);
    let french_only = model(&["fr"], false, false);

    assert_eq!(
        effective_language(&parakeet_v2, Some("de")),
        EffectiveLanguage { language: Some("en".into()), fallback: Some("en".into()) }
    );
    assert_eq!(
        effective_language(&parakeet_v3, Some("ja")),
        EffectiveLanguage { language: None, fallback: Some("auto".into()) }
    );
    assert_eq!(
        effective_language(&french_only, Some("de")),
        EffectiveLanguage { language: Some("fr".into()), fallback: Some("fr".into()) }
    );
}

/// ts: translate only when the model can and the source is not English
#[test]
fn translate_only_when_the_model_can_and_the_source_is_not_english() {
    let canary = model(&["en", "de", "es", "fr"], false, true);
    let whisper = model(&["en", "no", "tl", "he", "id", "zh", "yue"], true, false);

    assert_eq!(effective_task(&canary, true, Some("de")), VoiceTask::Translate);
    assert_eq!(effective_task(&canary, true, Some("en")), VoiceTask::Transcribe);
    assert_eq!(effective_task(&canary, false, Some("de")), VoiceTask::Transcribe);
    assert_eq!(effective_task(&whisper, true, Some("de")), VoiceTask::Transcribe);
    assert_eq!(effective_task(&canary, true, None), VoiceTask::Transcribe);
}

/// ts: intent normalization keeps auto and base codes only
#[test]
fn intent_normalization_keeps_auto_and_base_codes_only() {
    assert_eq!(normalize_language_intent(Some("auto")), Some("auto".into()));
    assert_eq!(normalize_language_intent(Some("DE")), Some("de".into()));
    assert_eq!(normalize_language_intent(Some("zh-TW")), Some("zh-tw".into()));
    assert_eq!(normalize_language_intent(Some("haw")), Some("haw".into()));
    assert_eq!(normalize_language_intent(Some("english")), None);
    assert_eq!(normalize_language_intent_value(&json!(3)), None);
}

/// ts: cloud providers get a base-code hint only for an explicit language
#[test]
fn cloud_providers_get_a_base_code_hint_only_for_an_explicit_language() {
    assert_eq!(cloud_language_hint(Some("de")), Some("de".into()));
    assert_eq!(cloud_language_hint(Some("zh-TW")), Some("zh".into()));
    assert_eq!(cloud_language_hint(Some("auto")), None);
    assert_eq!(cloud_language_hint(None), None);
    assert_eq!(cloud_language_hint(Some("english")), None);
}

/// Rust-only: dictation resolves a model's language in `aiden_voice::local_speech::catalog` and
/// Settings here; over the whole catalog they must name the same language and fallback.
#[test]
fn dictation_and_settings_resolve_the_same_language() {
    use aiden_voice::local_speech::catalog::{SPEECH_MODELS, effective_language as dictation_language};
    for spec in SPEECH_MODELS {
        for intent in
            [None, Some("auto"), Some("DE"), Some("nb"), Some("fil"), Some("zh-TW"), Some("ja"), Some("english")]
        {
            let settings = effective_language(&spec.into(), intent);
            assert_eq!(
                (settings.language, settings.fallback),
                dictation_language(spec, intent),
                "{} {intent:?}",
                spec.id
            );
        }
    }
}
