//! port-of: renderer/shared/model-preferences.test.ts

use aiden_json::{Value, json};
use aiden_provider_prefs::model_preferences::{
    MAX_PINNED_MODELS, MAX_RECENT_MODELS, ModelPreferencesPatch, normalize_pinned_models, normalize_recent_models,
    parse_model_preferences_patch, record_recent_model, remap_pinned_models_provider, remap_recent_models_provider,
    without_provider_pinned_models, without_provider_recent_models,
};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| (*s).to_owned()).collect()
}

fn list(values: impl IntoIterator<Item = String>) -> Value {
    Value::Array(values.into_iter().map(Value::from).collect())
}

fn patch(value: Value) -> Result<ModelPreferencesPatch, aiden_provider_prefs::PrefsError> {
    parse_model_preferences_patch(value.as_object().unwrap())
}

/// ts: pins are distinct provider::model strings capped at the documented limit
#[test]
fn pins_are_distinct_provider_model_strings_capped_at_the_documented_limit() {
    assert_eq!(normalize_pinned_models(Some(&json!("openai::gpt"))), None);
    assert_eq!(
        normalize_pinned_models(Some(&json!(["openai::gpt", 7, "openai::gpt", "nope", "::x", "google::gemini"]))),
        Some(strings(&["openai::gpt", "google::gemini"]))
    );
    assert_eq!(
        normalize_pinned_models(Some(&json!([format!("openai::{}", "m".repeat(1_024)), "a::b"]))),
        Some(strings(&["a::b"]))
    );
    let many = list((0..MAX_PINNED_MODELS + 3).map(|i| format!("p::m{i}")));
    assert_eq!(normalize_pinned_models(Some(&many)).map(|v| v.len()), Some(MAX_PINNED_MODELS));
}

/// ts: recent models are distinct provider::model strings, newest first, at most five
#[test]
fn recent_models_are_distinct_provider_model_strings_newest_first_at_most_five() {
    assert_eq!(MAX_RECENT_MODELS, 5);
    assert_eq!(normalize_recent_models(Some(&json!({ "openai::gpt": true }))), None);
    assert_eq!(
        normalize_recent_models(Some(&json!(["openai::gpt", 7, "openai::gpt", "nope", "google::gemini"]))),
        Some(strings(&["openai::gpt", "google::gemini"]))
    );
    assert_eq!(
        normalize_recent_models(Some(&json!(["p::1", "p::2", "p::3", "p::4", "p::5", "p::6", "p::7"]))),
        Some(strings(&["p::1", "p::2", "p::3", "p::4", "p::5"]))
    );
}

/// ts: recording a recent model moves it to the front and keeps the newest five
#[test]
fn recording_a_recent_model_moves_it_to_the_front_and_keeps_the_newest_five() {
    assert_eq!(record_recent_model(&[], "openai::gpt"), strings(&["openai::gpt"]));
    assert_eq!(record_recent_model(&strings(&["a::1", "b::2", "c::3"]), "b::2"), strings(&["b::2", "a::1", "c::3"]));
    assert_eq!(
        record_recent_model(&strings(&["a::1", "b::2", "c::3", "d::4", "e::5"]), "f::6"),
        strings(&["f::6", "a::1", "b::2", "c::3", "d::4"])
    );
    // Re-choosing the newest model leaves the history as it was.
    assert_eq!(record_recent_model(&strings(&["a::1", "b::2"]), "a::1"), strings(&["a::1", "b::2"]));
    // Something that is not a model key is never recorded.
    assert_eq!(record_recent_model(&strings(&["a::1"]), "not-a-model"), strings(&["a::1"]));
}

/// ts: a settings patch accepts valid pin and recent fields and rejects malformed or oversized ones
#[test]
fn a_settings_patch_accepts_valid_pin_and_recent_fields_and_rejects_malformed_or_oversized_ones() {
    assert_eq!(patch(json!({ "exaEnabled": true })).unwrap(), ModelPreferencesPatch::default());
    // Retired Model Pad fields are not part of this patch.
    assert_eq!(
        patch(json!({ "modelPadPlacements": {}, "modelPadMetric": "coding" })).unwrap(),
        ModelPreferencesPatch::default()
    );
    assert_eq!(
        patch(json!({ "pinnedModels": ["openai::gpt", "openai::gpt"] })).unwrap(),
        ModelPreferencesPatch { pinned_models: Some(strings(&["openai::gpt"])), recent_models: None }
    );
    assert_eq!(
        patch(json!({ "pinnedModels": [] })).unwrap(),
        ModelPreferencesPatch { pinned_models: Some(Vec::new()), recent_models: None }
    );
    assert_eq!(
        patch(json!({ "recentModels": ["openai::gpt", "bare", "openai::gpt"] })).unwrap(),
        ModelPreferencesPatch { pinned_models: None, recent_models: Some(strings(&["openai::gpt"])) }
    );
    assert!(patch(json!({ "recentModels": "openai::gpt" })).is_err());
    let mut too_many_recent = aiden_json::Object::new();
    too_many_recent.insert("recentModels", list((0..=MAX_RECENT_MODELS).map(|i| format!("p::m{i}"))));
    assert!(parse_model_preferences_patch(&too_many_recent).is_err());
    assert!(patch(json!({ "pinnedModels": "openai::gpt" })).is_err());
    let mut too_many_pins = aiden_json::Object::new();
    too_many_pins.insert("pinnedModels", list((0..=MAX_PINNED_MODELS).map(|i| format!("p::m{i}"))));
    assert!(parse_model_preferences_patch(&too_many_pins).is_err());
}

/// ts: provider remap moves pins and recents while a canonical entry wins
#[test]
fn provider_remap_moves_pins_and_recents_while_a_canonical_entry_wins() {
    assert_eq!(
        remap_pinned_models_provider(
            Some(&strings(&["legacy::b", "openai::gpt", "canonical::b", "legacy::a"])),
            "legacy",
            "canonical"
        ),
        Some(strings(&["openai::gpt", "canonical::b", "canonical::a"]))
    );
    assert_eq!(
        remap_recent_models_provider(
            Some(&strings(&["legacy::b", "canonical::b", "legacy::a"])),
            "legacy",
            "canonical"
        ),
        Some(strings(&["canonical::b", "canonical::a"]))
    );
    assert_eq!(
        remap_pinned_models_provider(Some(&strings(&["legacy-other::c"])), "legacy", "canonical"),
        Some(strings(&["legacy-other::c"]))
    );
    assert_eq!(remap_recent_models_provider(None, "legacy", "canonical"), None);
    assert_eq!(remap_pinned_models_provider(None, "legacy", "canonical"), None);
}

/// ts: provider removal drops only that provider's pins and recents
#[test]
fn provider_removal_drops_only_that_providers_pins_and_recents() {
    assert_eq!(
        without_provider_pinned_models(Some(&strings(&["gone::a", "kept::a"])), "gone"),
        Some(strings(&["kept::a"]))
    );
    assert_eq!(
        without_provider_recent_models(Some(&strings(&["kept::a", "gone::b", "gone-too::c"])), "gone"),
        Some(strings(&["kept::a", "gone-too::c"]))
    );
}
