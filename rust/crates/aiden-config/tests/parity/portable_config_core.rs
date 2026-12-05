//! port-of: main/services/portable-config-core.test.ts

use std::fs;

use aiden_config::Migration;
use aiden_config::guards::{
    CONFIGURED_SKILL_AGGREGATE_BYTES, CONFIGURED_SKILL_ENTRIES, SKILL_INSTRUCTION_BYTES, is_configured_skill_list,
    is_provider_alias_map,
};
use aiden_json::{Object, Value, json};

use crate::support::Base;

fn read_json(path: &std::path::Path) -> Value {
    aiden_json::parse(&fs::read_to_string(path).unwrap()).unwrap()
}

fn skill(id: &str, instructions: &str) -> Value {
    json!({ "id": id, "name": format!("Skill {id}"), "description": "", "instructions": instructions, "enabled": true })
}

/// ts: configured skill lists enforce per-entry, count, and aggregate bounds
#[test]
fn configured_skill_lists_enforce_per_entry_count_and_aggregate_bounds() {
    let too_many: Vec<Value> = (0..=CONFIGURED_SKILL_ENTRIES).map(|i| skill(&i.to_string(), "i")).collect();
    assert!(!is_configured_skill_list(&Value::Array(too_many)));
    assert!(!is_configured_skill_list(&json!([skill("oversized", &"i".repeat(SKILL_INSTRUCTION_BYTES + 1))])));
    let aggregate = "i".repeat(SKILL_INSTRUCTION_BYTES);
    let count = CONFIGURED_SKILL_AGGREGATE_BYTES / SKILL_INSTRUCTION_BYTES + 1;
    let list: Vec<Value> = (0..count).map(|i| skill(&format!("aggregate-{i}"), &aggregate)).collect();
    assert!(!is_configured_skill_list(&Value::Array(list)));
}

/// ts: portable config ingestion with unsafe skill bounds publishes no skills
#[test]
fn portable_config_ingestion_with_unsafe_skill_bounds_publishes_no_skills() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let doc = json!({
        "providers": [], "providerIdAliases": {}, "mcpServers": [],
        "skills": [{ "id": "oversized", "name": "Oversized", "description": "", "instructions": "i".repeat(SKILL_INSTRUCTION_BYTES + 1), "enabled": true }]
    });
    fs::write(base.portable_file(), aiden_json::to_string(&doc)).unwrap();
    let stores = base.stores();
    assert_eq!(stores.portable.load().unwrap().get("skills"), Some(&json!([])));
    assert!(stores.portable.loaded_from_unsafe_file().unwrap());
}

/// ts: provider alias validation is bounded and resolves accepted chains linearly
#[test]
fn provider_alias_validation_is_bounded_and_resolves_accepted_chains_linearly() {
    let mut accepted = Object::new();
    for i in 0..256 {
        let target = if i == 255 { "custom:terminal".to_owned() } else { format!("legacy-{}", i + 1) };
        accepted.insert(format!("legacy-{i}"), target.into());
    }
    assert!(is_provider_alias_map(&Value::Object(accepted.clone())));
    let mut too_deep = accepted;
    too_deep.insert("legacy-255", "legacy-256".into());
    too_deep.insert("legacy-256", "custom:terminal".into());
    assert!(!is_provider_alias_map(&Value::Object(too_deep)));
    let mut too_many = Object::new();
    for i in 0..4_097 {
        too_many.insert(format!("old-{i}"), format!("custom:provider-{i}").into());
    }
    assert!(!is_provider_alias_map(&Value::Object(too_many)));
}

/// ts: a fresh install with no legacy file still gets a portable config
#[test]
fn a_fresh_install_with_no_legacy_file_still_gets_a_portable_config() {
    let base = Base::new("aiden-portable-");
    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);
    assert_eq!(
        read_json(&base.portable_file()),
        json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] })
    );
    assert!(base.portable_root().join("README.md").exists());
    assert!(!base.user_data().join("config.json.pre-aiden-dir").exists(), "nothing to archive");
    assert_eq!(
        read_json(&base.local_file()).get("seeded"),
        Some(&json!(false)),
        "a fresh install has not seeded providers yet"
    );
}

/// ts: deleting the portable file after migration yields defaults, not the old snapshot
#[test]
fn deleting_the_portable_file_after_migration_yields_defaults_not_the_old_snapshot() {
    // The TS case starts from a legacy profile; the legacy split is v0.2, so this port starts
    // from a fresh profile with a provider added after migration.
    let base = Base::new("aiden-portable-");
    let first = base.stores();
    assert_eq!(first.ensure_migrated(), Migration::Complete);
    first
        .portable
        .mutate(|config| {
            config.as_object_mut().unwrap().insert(
                "providers",
                json!([{ "id": "custom-lmstudio", "kind": "openai", "label": "LM Studio", "baseUrl": "http://localhost:1234/v1", "needsKey": false }]),
            );
            Ok(())
        })
        .unwrap();
    first
        .portable
        .mutate(|config| {
            config.as_object_mut().unwrap().insert("providers", json!([]));
            Ok(())
        })
        .unwrap();
    fs::remove_file(base.portable_file()).unwrap();
    let next = base.stores();
    assert_eq!(next.ensure_migrated(), Migration::Complete);
    assert_eq!(
        next.portable.load().unwrap(),
        json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] })
    );
}

/// ts: settings persistence preserves future assistant fields and values
#[test]
fn settings_persistence_preserves_future_assistant_fields_and_values() {
    let base = Base::new("aiden-portable-");
    let future = json!({
        "settings": {
            "assistant": {
                "version": 99,
                "model": { "providerId": "future-provider", "modelId": "future-model" },
                "permission": "future-permission",
                "futureToggle": "keep-me"
            },
            "profileName": "Before"
        }
    });
    fs::write(base.user_data().join("settings.json"), aiden_json::to_string(&future)).unwrap();
    let stores = base.stores();
    stores
        .settings
        .mutate(|doc| {
            doc.as_object_mut()
                .unwrap()
                .get_mut("settings")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("profileName", "After".into());
            Ok(())
        })
        .unwrap();
    let saved = read_json(&base.user_data().join("settings.json"));
    assert_eq!(saved.get("settings").unwrap().get("assistant"), future.get("settings").unwrap().get("assistant"));
    assert_eq!(saved.get("settings").unwrap().get("profileName"), Some(&json!("After")));
}

/// ts: pins and recent models survive a settings.json load and reload into a fresh store with invalid entries dropped
#[test]
fn pins_and_recent_models_survive_a_settings_json_load_and_reload_into_a_fresh_store_with_invalid_entries_dropped() {
    let base = Base::new("aiden-portable-");
    let raw = json!({ "settings": {
        "pinnedModels": ["openai::gpt", "openai::gpt", 42, "bare-model", "google::gemini"],
        "recentModels": ["google::gemini", "bare-model", "google::gemini", "p::1", "p::2", "p::3", "p::4"]
    }});
    fs::write(base.user_data().join("settings.json"), aiden_json::to_string(&raw)).unwrap();
    let loaded = base.stores().settings.load().unwrap();
    assert_eq!(loaded.get("settings").unwrap().get("pinnedModels"), Some(&json!(["openai::gpt", "google::gemini"])));
    assert_eq!(
        loaded.get("settings").unwrap().get("recentModels"),
        Some(&json!(["google::gemini", "p::1", "p::2", "p::3", "p::4"]))
    );
    let target = Base::new("aiden-portable-");
    fs::write(target.user_data().join("settings.json"), aiden_json::to_string(&loaded)).unwrap();
    let reloaded = target.stores().settings.load().unwrap();
    assert_eq!(reloaded.get("settings").unwrap().get("pinnedModels"), Some(&json!(["openai::gpt", "google::gemini"])));
    assert_eq!(
        reloaded.get("settings").unwrap().get("recentModels"),
        Some(&json!(["google::gemini", "p::1", "p::2", "p::3", "p::4"]))
    );
    // The `runtimeSettingsFrom` half of this case belongs to aiden-settings-core's projection;
    // the persistence normalizer applies the same rule to wrong shapes.
    let wrong = aiden_config::normalize::normalize_settings_shape(
        &json!({ "settings": { "pinnedModels": { "openai::gpt": true }, "recentModels": "openai::gpt" } }),
    );
    assert_eq!(wrong.get("settings").unwrap().get("pinnedModels"), None);
    assert_eq!(wrong.get("settings").unwrap().get("recentModels"), None);
}

/// ts: leftover Model Pad keys in settings.json load cleanly and are gone after the next save
#[test]
fn leftover_model_pad_keys_in_settings_json_load_cleanly_and_are_gone_after_the_next_save() {
    let base = Base::new("aiden-portable-");
    let raw = json!({ "settings": {
        "profileName": "Before",
        "pinnedModels": ["openai::gpt"],
        "modelPadPlacements": { "openai::gpt": { "x": 0.25, "y": 0.75, "xSource": "user", "ySource": "benchmark", "yMetric": "coding" }, "not-a-model-key": "anything" },
        "modelPadMetric": "agentic"
    }});
    let file = base.user_data().join("settings.json");
    fs::write(&file, aiden_json::to_string(&raw)).unwrap();
    let stores = base.stores();
    let loaded = stores.settings.load().unwrap();
    let settings = loaded.get("settings").unwrap().as_object().unwrap();
    assert!(!settings.contains_key("modelPadPlacements"));
    assert!(!settings.contains_key("modelPadMetric"));
    assert_eq!(settings.get("pinnedModels"), Some(&json!(["openai::gpt"])));
    assert_eq!(settings.get("profileName"), Some(&json!("Before")));
    stores
        .settings
        .mutate(|doc| {
            doc.as_object_mut()
                .unwrap()
                .get_mut("settings")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("profileName", "After".into());
            Ok(())
        })
        .unwrap();
    let saved = read_json(&file);
    let saved = saved.get("settings").unwrap().as_object().unwrap();
    assert!(!saved.contains_key("modelPadPlacements"));
    assert!(!saved.contains_key("modelPadMetric"));
    assert_eq!(saved.get("profileName"), Some(&json!("After")));
    assert_eq!(saved.get("pinnedModels"), Some(&json!(["openai::gpt"])));
}

/// ts: settings.json keeps a known new-chat level and drops an unknown one and any stray Agent Slider
#[test]
fn settings_json_keeps_a_known_new_chat_level_and_drops_an_unknown_one_and_any_stray_agent_slider() {
    let base = Base::new("aiden-portable-");
    let slider = json!({ "version": 1, "stops": [{ "id": "a", "label": "A" }, { "id": "b", "label": "B" }, { "id": "c", "label": "C" }], "homeStopId": "b" });
    fs::write(
        base.user_data().join("settings.json"),
        aiden_json::to_string(
            &json!({ "settings": { "lastModel": "gpt", "lastThinkingLevel": "xhigh", "agentSlider": slider } }),
        ),
    )
    .unwrap();
    let loaded = base.stores().settings.load().unwrap();
    assert_eq!(loaded.get("settings").unwrap().get("lastThinkingLevel"), Some(&json!("xhigh")));
    assert!(
        loaded.get("settings").unwrap().get("agentSlider").is_none(),
        "the slider's only home is the portable config"
    );
    let target = Base::new("aiden-portable-");
    fs::write(
        target.user_data().join("settings.json"),
        aiden_json::to_string(&json!({ "settings": { "lastModel": "gpt", "lastThinkingLevel": "turbo" } })),
    )
    .unwrap();
    let unknown = target.stores().settings.load().unwrap();
    assert_eq!(unknown.get("settings").unwrap().get("lastThinkingLevel"), None);
    assert_eq!(unknown.get("settings").unwrap().get("lastModel"), Some(&json!("gpt")));
}
