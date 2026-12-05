//! Per-provider thinking levels: `renderer/shared/anthropic-thinking.ts`, `codex-thinking.ts`,
//! `google-thinking.ts` (one [`ThinkingFamily`] each) and `provider-thinking.ts` (nested
//! provider -> model preferences for built-in and custom providers).
//!
//! Persisted maps are `aiden_json` objects so unknown keys keep their JavaScript order and
//! opaque future values survive a merge, as in TS.

use aiden_json::{Object, Value};
use aiden_shared::generation_thinking::{GENERATION_THINKING_LEVELS, is_generation_thinking_level};

use crate::PrefsError;

const MAX_THINKING_MODEL_PREFERENCES: usize = 256;
const MAX_MODEL_ID_CHARS: usize = 256;

pub(crate) fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The model capabilities the level filters read (`{ reasoning?, thinkingLevelMap? }`).
/// `thinking_level_map` values: a string is a mapped level, `null` an unsupported one, and an
/// absent key leaves the default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThinkingModel {
    pub reasoning: Option<bool>,
    pub thinking_level_map: Option<Object>,
}

impl ThinkingModel {
    /// A reasoning model with `map`.
    pub fn reasoning(map: Option<Object>) -> Self {
        Self { reasoning: Some(true), thinking_level_map: map }
    }

    fn mapped(&self, level: &str) -> Option<&Value> {
        self.thinking_level_map.as_ref()?.get(level)
    }
}

/// One provider family's levels and persisted preference map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThinkingFamily {
    /// The name in error messages ("Anthropic", "Codex", "Google").
    pub name: &'static str,
    /// Lowest to highest.
    pub levels: &'static [&'static str],
    /// The level used when none is chosen.
    pub default_level: &'static str,
    /// Levels shown only when the model's map names them.
    pub opt_in: &'static [&'static str],
    /// Whether `off` is always offered (Aiden's no-exposed-thoughts state).
    pub always_off: bool,
    /// Normalization falls back to `levels[0]` instead of the default (Google).
    pub fallback_first: bool,
}

/// `ANTHROPIC_THINKING_LEVELS` and friends.
pub const ANTHROPIC: ThinkingFamily = ThinkingFamily {
    name: "Anthropic",
    levels: &["off", "low", "medium", "high", "xhigh", "max"],
    default_level: "high",
    opt_in: &["xhigh", "max"],
    always_off: true,
    fallback_first: false,
};

/// `CODEX_THINKING_LEVELS` and friends.
pub const CODEX: ThinkingFamily = ThinkingFamily {
    name: "Codex",
    levels: &["low", "medium", "high", "xhigh", "max"],
    default_level: "medium",
    opt_in: &["xhigh", "max"],
    always_off: false,
    fallback_first: false,
};

/// `GOOGLE_THINKING_LEVELS` and friends.
pub const GOOGLE: ThinkingFamily = ThinkingFamily {
    name: "Google",
    levels: &["off", "low", "medium", "high", "xhigh"],
    default_level: "off",
    opt_in: &["xhigh"],
    always_off: true,
    fallback_first: true,
};

impl ThinkingFamily {
    /// `is<Family>ThinkingLevel`.
    pub fn is_level(&self, value: Option<&Value>) -> bool {
        value.and_then(Value::as_str).is_some_and(|v| self.levels.contains(&v))
    }

    /// `is<Family>ThinkingLevel` for a string.
    pub fn is_level_str(&self, value: &str) -> bool {
        self.levels.contains(&value)
    }

    /// `<family>ThinkingLevelsForModel`: the distinct native outcomes the model supports.
    pub fn levels_for_model(&self, model: &ThinkingModel) -> Vec<&'static str> {
        if model.reasoning != Some(true) {
            return Vec::new();
        }
        self.levels
            .iter()
            .copied()
            .filter(|level| {
                if self.always_off && *level == "off" {
                    return true;
                }
                let mapped = model.mapped(level);
                if matches!(mapped, Some(Value::Null)) {
                    return false;
                }
                if self.opt_in.contains(level) { mapped.is_some() } else { true }
            })
            .collect()
    }

    /// `<family>ThinkingCanDisable` (Anthropic and Google).
    pub fn can_disable(&self, model: &ThinkingModel) -> bool {
        model.reasoning == Some(true) && !matches!(model.mapped("off"), Some(Value::Null))
    }

    /// `normalize<Family>ThinkingLevel`.
    pub fn normalize(&self, levels: &[&'static str], value: Option<&str>) -> &'static str {
        if let Some(value) = value
            && let Some(found) = levels.iter().find(|l| **l == value && self.is_level_str(value))
        {
            return found;
        }
        if !self.fallback_first && levels.contains(&self.default_level) {
            return self.default_level;
        }
        levels.first().copied().unwrap_or(self.default_level)
    }

    /// `parse<Family>ThinkingPreferences`.
    pub fn parse_preferences(&self, value: Option<&Value>) -> Result<Object, PrefsError> {
        let Some(entries) = value.and_then(Value::as_object) else {
            return Err(PrefsError::new(format!("Invalid {} thinking preferences.", self.name)));
        };
        if entries.len() > MAX_THINKING_MODEL_PREFERENCES {
            return Err(PrefsError::new(format!("Too many {} thinking preferences.", self.name)));
        }
        let mut parsed = Object::new();
        for (model_id, level) in entries {
            if model_id.is_empty() || js_len(model_id) > MAX_MODEL_ID_CHARS || !self.is_level(Some(level)) {
                return Err(PrefsError::new(format!("Invalid {} thinking preference.", self.name)));
            }
            parsed.insert(model_id.clone(), level.clone());
        }
        Ok(parsed)
    }

    /// `merge<Family>ThinkingPreference`: unrelated (even opaque) entries are kept.
    pub fn merge_preference(&self, current: Option<&Value>, model_id: &str, level: &str) -> Result<Object, PrefsError> {
        let mut entries: Object = current
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter(|(id, _)| !id.is_empty() && js_len(id) <= MAX_MODEL_ID_CHARS && *id != model_id)
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if entries.len() >= MAX_THINKING_MODEL_PREFERENCES {
            return Err(PrefsError::new(format!("Too many {} thinking preferences.", self.name)));
        }
        entries.insert(model_id, Value::from(level));
        Ok(entries)
    }
}

const MAX_PROVIDERS: usize = 128;
const MAX_MODELS_TOTAL: usize = 512;
const MAX_ID_CHARS: usize = 256;

fn valid_id(id: &str) -> bool {
    !id.is_empty() && js_len(id) <= MAX_ID_CHARS
}

/// `parseProviderThinkingPreferences`: `{ providerId: { modelId: level } }`, empty providers
/// dropped.
pub fn parse_provider_thinking_preferences(value: Option<&Value>) -> Result<Object, PrefsError> {
    let invalid = || PrefsError::new("Invalid provider thinking preference.");
    let Some(providers) = value.and_then(Value::as_object) else {
        return Err(PrefsError::new("Invalid provider thinking preferences."));
    };
    if providers.len() > MAX_PROVIDERS {
        return Err(PrefsError::new("Too many provider thinking preferences."));
    }
    let mut total = 0usize;
    let mut parsed = Object::new();
    for (provider_id, raw_models) in providers {
        let Some(raw_models) = raw_models.as_object().filter(|_| valid_id(provider_id)) else {
            return Err(invalid());
        };
        let mut models = Object::new();
        for (model_id, level) in raw_models {
            total += 1;
            let level_ok = level.as_str().is_some_and(is_generation_thinking_level);
            if total > MAX_MODELS_TOTAL || !valid_id(model_id) || !level_ok {
                return Err(invalid());
            }
            models.insert(model_id.clone(), level.clone());
        }
        if !models.is_empty() {
            parsed.insert(provider_id.clone(), Value::Object(models));
        }
    }
    Ok(parsed)
}

/// `mergeProviderThinkingPreference`.
pub fn merge_provider_thinking_preference(
    current: Option<&Value>,
    provider_id: &str,
    model_id: &str,
    level: &str,
) -> Result<Object, PrefsError> {
    if !valid_id(provider_id) || !valid_id(model_id) {
        return Err(PrefsError::new("Invalid provider thinking preference."));
    }
    let provider_entries: Vec<(&String, &Object)> = current
        .and_then(Value::as_object)
        .map(|o| o.iter().filter(|(id, _)| valid_id(id)).filter_map(|(id, m)| m.as_object().map(|m| (id, m))).collect())
        .unwrap_or_default();
    let too_many = || PrefsError::new("Too many provider thinking preferences.");
    if !provider_entries.iter().any(|(id, _)| *id == provider_id) && provider_entries.len() >= MAX_PROVIDERS {
        return Err(too_many());
    }
    let total: usize = provider_entries.iter().map(|(_, m)| m.len()).sum();
    let current_models = provider_entries.iter().find(|(id, _)| *id == provider_id).map(|(_, m)| *m);
    if !current_models.is_some_and(|m| m.contains_key(model_id)) && total >= MAX_MODELS_TOTAL {
        return Err(too_many());
    }
    let mut next = Object::new();
    for (id, models) in &provider_entries {
        if *id != provider_id {
            next.insert((*id).clone(), Value::Object((*models).clone()));
        }
    }
    let mut models: Object = current_models
        .map(|m| {
            m.iter().filter(|(id, _)| valid_id(id) && *id != model_id).map(|(k, v)| (k.clone(), v.clone())).collect()
        })
        .unwrap_or_default();
    models.insert(model_id, Value::from(level));
    next.insert(provider_id, Value::Object(models));
    Ok(next)
}

/// `normalizeProviderThinkingLevel`: the value when declared, else medium, high, low, off,
/// else the first declared level.
pub fn normalize_provider_thinking_level<'a>(levels: &[&'a str], value: Option<&str>) -> &'a str
where
    'static: 'a,
{
    if let Some(value) = value
        && is_generation_thinking_level(value)
        && let Some(found) = levels.iter().find(|l| **l == value)
    {
        return found;
    }
    for preferred in ["medium", "high", "low", "off"] {
        if let Some(found) = levels.iter().find(|l| **l == preferred) {
            return found;
        }
    }
    levels.first().copied().unwrap_or(GENERATION_THINKING_LEVELS[0])
}
