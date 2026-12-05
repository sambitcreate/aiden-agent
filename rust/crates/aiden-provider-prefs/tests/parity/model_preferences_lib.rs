//! port-of: renderer/lib/model-preferences.test.tsx
//!
//! The React hook and query client become [`ModelPreferencesCache`] driven by a fake settings
//! server; the same titles assert the same reads, writes and cache states.

use std::collections::VecDeque;

use aiden_json::{Object, Value, json};
use aiden_provider_prefs::model_preferences::{
    ModelPreferences, ModelPreferencesCache, ModelPreferencesPatch, SaveFinish, SaveStart,
};

/// The `settings:get` / `settings:set` handlers of the TS test.
struct SettingsServer {
    current: Object,
    fail_writes: bool,
    writes: Vec<Object>,
}

impl SettingsServer {
    fn new(initial: Value, fail_writes: bool) -> Self {
        Self { current: initial.as_object().cloned().unwrap(), fail_writes, writes: Vec::new() }
    }

    fn set(&mut self, patch: &Object) -> Result<Object, String> {
        self.writes.push(patch.clone());
        if self.fail_writes {
            return Err("disk full".to_owned());
        }
        for (k, v) in patch.iter() {
            self.current.insert(k.clone(), v.clone());
        }
        Ok(self.current.clone())
    }
}

fn add_gemini(current: &ModelPreferences) -> ModelPreferencesPatch {
    let mut pinned = current.pinned_models.clone();
    pinned.push("google::gemini".to_owned());
    let mut recent = vec!["google::gemini".to_owned()];
    recent.extend(current.recent_models.iter().cloned());
    ModelPreferencesPatch { pinned_models: Some(pinned), recent_models: Some(recent) }
}

/// Run one save to completion against `server`, refetching on a failed newest write.
fn save(
    cache: &mut ModelPreferencesCache,
    server: &mut SettingsServer,
    update: impl FnOnce(&ModelPreferences) -> ModelPreferencesPatch,
) -> Result<Object, String> {
    match cache.begin_save(update) {
        SaveStart::Unchanged(settings) => Ok(settings.unwrap_or_else(|| server.current.clone())),
        SaveStart::Write { ticket, patch } => {
            let result = server.set(&patch);
            if cache.finish_save(ticket, &result) == SaveFinish::Refetch {
                cache.set_settings(server.current.clone());
            }
            result
        }
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| (*s).to_owned()).collect()
}

/// ts: pins and recents read from settings and save through the settings patch
#[test]
fn pins_and_recents_read_from_settings_and_save_through_the_settings_patch() {
    let mut server = SettingsServer::new(
        json!({ "pinnedModels": ["openai::gpt", "broken"], "recentModels": ["openai::gpt"], "exaEnabled": true }),
        false,
    );
    let mut cache = ModelPreferencesCache::new(None);
    assert!(!cache.ready());
    cache.set_settings(server.current.clone());
    assert!(cache.ready());
    // A hand-edited invalid entry never reaches list consumers.
    assert_eq!(cache.preferences().pinned_models, strings(&["openai::gpt"]));
    assert_eq!(cache.preferences().recent_models, strings(&["openai::gpt"]));

    save(&mut cache, &mut server, add_gemini).unwrap();

    assert_eq!(cache.preferences().recent_models, strings(&["google::gemini", "openai::gpt"]));
    assert_eq!(cache.preferences().pinned_models, strings(&["openai::gpt", "google::gemini"]));
    assert_eq!(server.writes.len(), 1);
    let mut keys: Vec<&String> = server.writes[0].keys().collect();
    keys.sort();
    assert_eq!(keys, ["pinnedModels", "recentModels"]);
    assert_eq!(server.current.get("exaEnabled"), Some(&Value::Bool(true)));
    assert_eq!(server.current.get("pinnedModels"), Some(&json!(["openai::gpt", "google::gemini"])));
}

/// ts: a failed save rejects and restores the persisted settings
#[test]
fn a_failed_save_rejects_and_restores_the_persisted_settings() {
    let mut server = SettingsServer::new(json!({ "pinnedModels": ["openai::gpt"] }), true);
    let mut cache = ModelPreferencesCache::new(Some(server.current.clone()));
    let error = save(&mut cache, &mut server, add_gemini).unwrap_err();
    assert!(error.contains("disk full"));
    assert_eq!(cache.preferences().pinned_models, strings(&["openai::gpt"]));
    assert!(cache.preferences().recent_models.is_empty());
}

/// ts: overlapping pin saves never lose an update when replies arrive late
#[test]
fn overlapping_pin_saves_never_lose_an_update_when_replies_arrive_late() {
    let mut server = SettingsServer::new(json!({ "pinnedModels": [], "exaEnabled": true }), false);
    let mut cache = ModelPreferencesCache::new(Some(server.current.clone()));
    // The server applies each patch on arrival, in order, but answers only when released.
    let mut replies: VecDeque<(u64, Result<Object, String>)> = VecDeque::new();
    let toggle =
        |cache: &mut ModelPreferencesCache, server: &mut SettingsServer, value: &str, replies: &mut VecDeque<_>| {
            let start = cache.begin_save(|current| {
                let mut pins = current.pinned_models.clone();
                if pins.iter().any(|p| p == value) {
                    pins.retain(|p| p != value);
                } else {
                    pins.push(value.to_owned());
                }
                ModelPreferencesPatch { pinned_models: Some(pins), recent_models: None }
            });
            if let SaveStart::Write { ticket, patch } = start {
                replies.push_back((ticket, server.set(&patch)));
            }
        };
    let cached_pins = |cache: &ModelPreferencesCache| cache.preferences().pinned_models;

    toggle(&mut cache, &mut server, "p::x", &mut replies);
    toggle(&mut cache, &mut server, "p::y", &mut replies);
    assert_eq!(cached_pins(&cache), strings(&["p::x", "p::y"]));
    let (ticket, reply) = replies.pop_front().unwrap(); // the reply to x lands while y is in flight
    assert_eq!(cache.finish_save(ticket, &reply), SaveFinish::Superseded);
    assert_eq!(cached_pins(&cache), strings(&["p::x", "p::y"]));
    toggle(&mut cache, &mut server, "p::z", &mut replies);
    assert_eq!(cached_pins(&cache), strings(&["p::x", "p::y", "p::z"]));
    while let Some((ticket, reply)) = replies.pop_front() {
        cache.finish_save(ticket, &reply);
    }

    assert_eq!(server.current.get("pinnedModels"), Some(&json!(["p::x", "p::y", "p::z"])));
    assert_eq!(cached_pins(&cache), strings(&["p::x", "p::y", "p::z"]));
    assert_eq!(server.current.get("exaEnabled"), Some(&Value::Bool(true)));
}

/// ts: an update that changes nothing sends no write and leaves the cache alone
#[test]
fn an_update_that_changes_nothing_sends_no_write_and_leaves_the_cache_alone() {
    let mut server = SettingsServer::new(json!({ "pinnedModels": ["p::x"] }), false);
    let mut cache = ModelPreferencesCache::new(Some(server.current.clone()));
    let before = cache.settings().cloned();
    let result = save(&mut cache, &mut server, |_| ModelPreferencesPatch::default()).unwrap();
    assert!(server.writes.is_empty());
    assert_eq!(cache.settings().cloned(), before);
    assert_eq!(result.get("pinnedModels"), Some(&json!(["p::x"])));
}
