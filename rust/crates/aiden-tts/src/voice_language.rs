//! Voice language intent resolution (`renderer/shared/voice-language.ts`).

use regex::Regex;
use std::sync::OnceLock;

/// What a model understands, as language resolution needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageCapableModel<'a> {
    pub languages: &'a [&'a str],
    pub auto_detect: bool,
    pub translate_to_english: bool,
}

impl From<&aiden_voice::local_speech::catalog::SpeechModelSpec> for LanguageCapableModel<'static> {
    fn from(spec: &aiden_voice::local_speech::catalog::SpeechModelSpec) -> Self {
        Self {
            languages: spec.languages,
            auto_detect: spec.capabilities.auto_detect,
            translate_to_english: spec.capabilities.translate_to_english,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveLanguage {
    pub language: Option<String>,
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceTask {
    Transcribe,
    Translate,
}

fn alias_for(base: &str) -> Option<&'static str> {
    match base {
        "nb" => Some("no"),
        "fil" => Some("tl"),
        "iw" => Some("he"),
        "in" => Some("id"),
        _ => None,
    }
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn lang_code_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]{2,3}(-[a-z0-9]{2,8})?$").expect("valid regex"))
}

pub fn normalize_language_intent(value: Option<&str>) -> Option<String> {
    let raw = value?;
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "auto" {
        return Some("auto".to_owned());
    }
    if lang_code_re().is_match(&lower) { Some(lower) } else { None }
}

pub fn normalize_language_intent_value(value: &serde_json::Value) -> Option<String> {
    normalize_language_intent(value.as_str())
}

fn auto_choice(model: &LanguageCapableModel<'_>) -> Option<String> {
    if model.auto_detect {
        return None;
    }
    if model.languages.contains(&"en") {
        Some("en".to_owned())
    } else {
        Some((*model.languages.first().unwrap_or(&"en")).to_owned())
    }
}

/// Resolve a user's language intent for one model at the point of use; never persisted.
pub fn effective_language(model: &LanguageCapableModel<'_>, intent: Option<&str>) -> EffectiveLanguage {
    let normalized = normalize_language_intent(intent).unwrap_or_else(|| "auto".to_owned());
    if normalized == "auto" {
        return EffectiveLanguage { language: auto_choice(model), fallback: None };
    }
    let base = normalized.split('-').next().unwrap_or(&normalized);
    for candidate in [Some(normalized.as_str()), Some(base), alias_for(base)].into_iter().flatten() {
        if model.languages.contains(&candidate) {
            return EffectiveLanguage { language: Some(candidate.to_owned()), fallback: None };
        }
    }
    let chosen = auto_choice(model);
    let fallback = chosen.clone().or_else(|| Some("auto".to_owned()));
    EffectiveLanguage { language: chosen, fallback }
}

pub fn effective_task(model: &LanguageCapableModel<'_>, translate: bool, source: Option<&str>) -> VoiceTask {
    if translate && model.translate_to_english && matches!(source, Some(s) if s != "en") {
        VoiceTask::Translate
    } else {
        VoiceTask::Transcribe
    }
}
