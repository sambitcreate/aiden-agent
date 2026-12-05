//! Model-list pins and recent models: `renderer/shared/model-preferences.ts` (normalization,
//! provider remap/removal, settings patch validation) and the save path of
//! `renderer/lib/model-preferences.ts` as [`ModelPreferencesCache`], a synchronous state type
//! the settings query drives.

use aiden_json::{Object, Value};

use crate::PrefsError;
use crate::thinking::js_len;

pub const MAX_MODEL_KEY_LENGTH: usize = 1_024;
pub const MAX_PINNED_MODELS: usize = 200;
/// Recent models kept in history; the picker shows fewer.
pub const MAX_RECENT_MODELS: usize = 5;

const MODEL_KEY_SEPARATOR: &str = "::";

/// A bounded `provider::model` key with a non-empty provider and model.
pub fn is_model_key(value: &str) -> bool {
    if js_len(value) > MAX_MODEL_KEY_LENGTH {
        return false;
    }
    value.find(MODEL_KEY_SEPARATOR).is_some_and(|separator| separator > 0 && separator + 2 < value.len())
}

fn distinct_keys<'a>(values: impl Iterator<Item = &'a str>, cap: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        if is_model_key(value) && !out.iter().any(|v| v == value) {
            out.push(value.to_owned());
        }
    }
    out.truncate(cap);
    out
}

fn normalize_list(value: Option<&Value>, cap: usize) -> Option<Vec<String>> {
    let items = value?.as_array()?;
    Some(distinct_keys(items.iter().filter_map(Value::as_str), cap))
}

/// `normalizePinnedModels`.
pub fn normalize_pinned_models(value: Option<&Value>) -> Option<Vec<String>> {
    normalize_list(value, MAX_PINNED_MODELS)
}

/// `normalizeRecentModels`.
pub fn normalize_recent_models(value: Option<&Value>) -> Option<Vec<String>> {
    normalize_list(value, MAX_RECENT_MODELS)
}

fn pinned_from(keys: &[String]) -> Vec<String> {
    distinct_keys(keys.iter().map(String::as_str), MAX_PINNED_MODELS)
}

fn recent_from(keys: &[String]) -> Vec<String> {
    distinct_keys(keys.iter().map(String::as_str), MAX_RECENT_MODELS)
}

/// `recordRecentModel`: `value` first, its older entry and the oldest overflow dropped.
pub fn record_recent_model(recent: &[String], value: &str) -> Vec<String> {
    let history = recent_from(recent);
    if !is_model_key(value) {
        return history;
    }
    let mut next = vec![value.to_owned()];
    next.extend(history);
    recent_from(&next)
}

/// `ModelPreferencesPatch`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelPreferencesPatch {
    pub pinned_models: Option<Vec<String>>,
    pub recent_models: Option<Vec<String>>,
}

impl ModelPreferencesPatch {
    /// `Object.keys(patch).length === 0`.
    pub fn is_empty(&self) -> bool {
        self.pinned_models.is_none() && self.recent_models.is_none()
    }

    /// The `settings:set` patch.
    pub fn to_object(&self) -> Object {
        let mut patch = Object::new();
        let list = |v: &Vec<String>| Value::Array(v.iter().map(|s| Value::from(s.as_str())).collect());
        if let Some(pinned) = &self.pinned_models {
            patch.insert("pinnedModels", list(pinned));
        }
        if let Some(recent) = &self.recent_models {
            patch.insert("recentModels", list(recent));
        }
        patch
    }
}

/// `parseModelPreferencesPatch`: a wrong container or an oversized list is rejected; malformed
/// entries are dropped.
pub fn parse_model_preferences_patch(patch: &Object) -> Result<ModelPreferencesPatch, PrefsError> {
    let mut result = ModelPreferencesPatch::default();
    if let Some(pinned) = patch.get("pinnedModels") {
        let Some(items) = pinned.as_array() else { return Err(PrefsError::new("Invalid pinned models.")) };
        if items.len() > MAX_PINNED_MODELS {
            return Err(PrefsError::new(format!("At most {MAX_PINNED_MODELS} models can be pinned.")));
        }
        result.pinned_models = normalize_pinned_models(Some(pinned));
    }
    if let Some(recent) = patch.get("recentModels") {
        let Some(items) = recent.as_array() else { return Err(PrefsError::new("Invalid recent models.")) };
        if items.len() > MAX_RECENT_MODELS {
            return Err(PrefsError::new(format!("At most {MAX_RECENT_MODELS} recent models are kept.")));
        }
        result.recent_models = normalize_recent_models(Some(recent));
    }
    Ok(result)
}

fn remap_key(key: &str, source: &str, target: &str) -> String {
    let prefix = format!("{source}{MODEL_KEY_SEPARATOR}");
    match key.strip_prefix(&prefix) {
        Some(rest) => format!("{target}{MODEL_KEY_SEPARATOR}{rest}"),
        None => key.to_owned(),
    }
}

fn belongs_to(key: &str, provider_id: &str) -> bool {
    key.strip_prefix(provider_id).is_some_and(|rest| rest.starts_with(MODEL_KEY_SEPARATOR))
}

fn remap_list(
    normalize: fn(&[String]) -> Vec<String>,
    current: Option<&[String]>,
    source: &str,
    target: &str,
) -> Option<Vec<String>> {
    let keys = normalize(current?);
    if source == target {
        return Some(keys);
    }
    let remapped: Vec<String> = keys
        .iter()
        .filter_map(|key| {
            let next = remap_key(key, source, target);
            (next == *key || !keys.contains(&next)).then_some(next)
        })
        .collect();
    Some(normalize(&remapped))
}

/// `remapPinnedModelsProvider`: an existing canonical pin keeps its slot.
pub fn remap_pinned_models_provider(current: Option<&[String]>, source: &str, target: &str) -> Option<Vec<String>> {
    remap_list(pinned_from, current, source, target)
}

/// `remapRecentModelsProvider`.
pub fn remap_recent_models_provider(current: Option<&[String]>, source: &str, target: &str) -> Option<Vec<String>> {
    remap_list(recent_from, current, source, target)
}

/// `withoutProviderPinnedModels`.
pub fn without_provider_pinned_models(current: Option<&[String]>, provider_id: &str) -> Option<Vec<String>> {
    Some(pinned_from(current?).into_iter().filter(|k| !belongs_to(k, provider_id)).collect())
}

/// `withoutProviderRecentModels`.
pub fn without_provider_recent_models(current: Option<&[String]>, provider_id: &str) -> Option<Vec<String>> {
    Some(recent_from(current?).into_iter().filter(|k| !belongs_to(k, provider_id)).collect())
}

/// `ModelPreferences`: the persisted pins and recents, normalized fail-closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelPreferences {
    pub pinned_models: Vec<String>,
    /// Newest first.
    pub recent_models: Vec<String>,
}

/// `modelPreferencesFrom(settings)`.
pub fn model_preferences_from(settings: Option<&Object>) -> ModelPreferences {
    ModelPreferences {
        pinned_models: normalize_pinned_models(settings.and_then(|s| s.get("pinnedModels"))).unwrap_or_default(),
        recent_models: normalize_recent_models(settings.and_then(|s| s.get("recentModels"))).unwrap_or_default(),
    }
}

/// What [`ModelPreferencesCache::begin_save`] asks the caller to do.
#[derive(Debug, Clone, PartialEq)]
pub enum SaveStart {
    /// Nothing to store: resolve with these settings (load them first when `None`).
    Unchanged(Option<Object>),
    /// Send `patch` through `settings:set` after every earlier queued write settles, then report
    /// the reply with [`ModelPreferencesCache::finish_save`] and `ticket`.
    Write { ticket: u64, patch: Object },
}

/// What a finished write did to the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveFinish {
    /// The newest write's reply replaced the cache.
    Applied,
    /// An older write's reply; the cache keeps the newer optimistic state.
    Superseded,
    /// The newest write failed: refetch settings (invalidate the query) and reject the save.
    Refetch,
}

/// The settings query cache as the model-preferences save path uses it (one per query
/// client): optimistic updates, writes queued in call order, and only the newest write's
/// reply (or failure refetch) touching the cache.
#[derive(Debug, Clone, Default)]
pub struct ModelPreferencesCache {
    settings: Option<Object>,
    latest: u64,
}

impl ModelPreferencesCache {
    /// A cache holding `settings` (`None` before the first load).
    pub fn new(settings: Option<Object>) -> Self {
        Self { settings, latest: 0 }
    }

    /// The cached settings.
    pub fn settings(&self) -> Option<&Object> {
        self.settings.as_ref()
    }

    /// The settings query resolved (load or refetch).
    pub fn set_settings(&mut self, settings: Object) {
        self.settings = Some(settings);
    }

    /// `useModelPreferences().ready`.
    pub fn ready(&self) -> bool {
        self.settings.is_some()
    }

    /// The preferences every model list reads.
    pub fn preferences(&self) -> ModelPreferences {
        model_preferences_from(self.settings.as_ref())
    }

    /// Start `saveModelPreferences` with an updater composed on the cached view. An updater must
    /// never compose onto an unloaded view: load settings first ([`Self::set_settings`]).
    pub fn begin_save(&mut self, update: impl FnOnce(&ModelPreferences) -> ModelPreferencesPatch) -> SaveStart {
        let patch = update(&self.preferences());
        self.begin_save_patch(&patch)
    }

    /// Start `saveModelPreferences` with a fixed patch.
    pub fn begin_save_patch(&mut self, patch: &ModelPreferencesPatch) -> SaveStart {
        if patch.is_empty() {
            return SaveStart::Unchanged(self.settings.clone());
        }
        let patch = patch.to_object();
        if let Some(previous) = &mut self.settings {
            for (key, value) in patch.iter() {
                previous.insert(key.clone(), value.clone());
            }
        }
        self.latest += 1;
        SaveStart::Write { ticket: self.latest, patch }
    }

    /// Report a write's reply (`Ok(saved settings)`) or failure.
    pub fn finish_save<E>(&mut self, ticket: u64, result: &Result<Object, E>) -> SaveFinish {
        if ticket != self.latest {
            return SaveFinish::Superseded;
        }
        match result {
            Ok(saved) => {
                self.settings = Some(saved.clone());
                SaveFinish::Applied
            }
            Err(_) => SaveFinish::Refetch,
        }
    }
}
