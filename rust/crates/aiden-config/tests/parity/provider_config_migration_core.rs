//! port-of: main/services/provider-config-migration-core.test.ts

use aiden_config::guards::MAX_CONFIG_ID_LENGTH;
use aiden_config::provider_migration::{ProviderConfigMigrationShape, migrate_pi_provider_config};
use aiden_json::{Value, json};
use aiden_providers::discovery::{is_lm_studio_provider_id, is_ollama_provider_id};

fn provider(id: &str, base_url: &str, overrides: Value) -> Value {
    let mut record = json!({
        "id": id,
        "kind": "openai",
        "label": id,
        "baseUrl": base_url,
        "models": [],
        "needsKey": true,
        "isPreset": true,
        "deployment": "hosted",
    })
    .as_object()
    .cloned()
    .unwrap();
    for (key, value) in overrides.as_object().unwrap() {
        record.insert(key.clone(), value.clone());
    }
    Value::Object(record)
}

fn open_ai_preset() -> Value {
    provider(
        "openai",
        "https://api.openai.com/v1",
        json!({ "label": "OpenAI", "models": ["gpt-4o", "gpt-4o-mini", "gpt-4.1", "o3-mini"], "defaultModel": "gpt-4o" }),
    )
}

fn moonshot_preset() -> Value {
    provider(
        "moonshot",
        "https://api.moonshot.ai/v1",
        json!({
            "label": "Moonshot (Kimi)",
            "models": ["kimi-k2-0711-preview", "moonshot-v1-128k", "moonshot-v1-32k"],
            "defaultModel": "kimi-k2-0711-preview",
        }),
    )
}

fn shape(providers: Vec<Value>, last: &str, aliases: Option<Value>) -> ProviderConfigMigrationShape {
    ProviderConfigMigrationShape {
        providers,
        last_provider_id: Some(last.to_owned()),
        provider_id_aliases: aliases.map(|a| a.as_object().cloned().unwrap()),
    }
}

fn ids(config: &ProviderConfigMigrationShape) -> Vec<&str> {
    config.providers.iter().map(|p| p.get("id").and_then(Value::as_str).unwrap()).collect()
}

fn aliases(config: &ProviderConfigMigrationShape) -> Value {
    Value::Object(config.provider_id_aliases.clone().unwrap_or_default())
}

/// ts: removes only untouched cloud presets and namespaces legacy local connections
#[test]
fn removes_only_untouched_cloud_presets_and_namespaces_legacy_local_connections() {
    let mut config = shape(
        vec![
            open_ai_preset(),
            moonshot_preset(),
            provider(
                "lmstudio",
                "http://localhost:1234/v1",
                json!({ "label": "LM Studio (local)", "needsKey": false, "deployment": "local" }),
            ),
            provider(
                "ollama",
                "http://localhost:11434/v1",
                json!({ "label": "Ollama (local)", "needsKey": false, "deployment": "local" }),
            ),
        ],
        "moonshot",
        None,
    );

    assert!(migrate_pi_provider_config(&mut config, None));
    assert_eq!(config.last_provider_id.as_deref(), Some("moonshotai"));
    assert_eq!(aliases(&config), json!({ "lmstudio": "custom:lmstudio", "ollama": "custom:ollama" }));
    assert_eq!(ids(&config), ["custom:lmstudio", "custom:ollama"]);
    assert!(!migrate_pi_provider_config(&mut config, None));
}

/// ts: moves released onboarding local IDs onto their canonical aliases
#[test]
fn moves_released_onboarding_local_ids_onto_their_canonical_aliases() {
    let mut config = shape(
        vec![
            provider(
                "custom:onboarding-lmstudio",
                "http://localhost:1234/v1",
                json!({
                    "label": "LM Studio (local)",
                    "models": ["loaded-model"],
                    "defaultModel": "loaded-model",
                    "needsKey": false,
                    "deployment": "local",
                }),
            ),
            provider(
                "custom:onboarding-ollama",
                "http://localhost:11434/v1",
                json!({
                    "label": "Ollama (local)",
                    "models": ["qwen3:latest"],
                    "defaultModel": "qwen3:latest",
                    "needsKey": false,
                    "deployment": "local",
                }),
            ),
        ],
        "custom:onboarding-lmstudio",
        None,
    );

    assert!(migrate_pi_provider_config(&mut config, None));
    assert_eq!(ids(&config), ["custom:lmstudio", "custom:ollama"]);
    assert_eq!(
        aliases(&config),
        json!({ "custom:onboarding-lmstudio": "custom:lmstudio", "custom:onboarding-ollama": "custom:ollama" })
    );
    assert_eq!(config.last_provider_id.as_deref(), Some("custom:lmstudio"));
    assert_eq!(config.providers[0].get("models"), Some(&json!(["loaded-model"])));
    assert!(!migrate_pi_provider_config(&mut config, None));
}

/// ts: keeps both local connections when a released onboarding ID collides with canonical intent
#[test]
fn keeps_both_local_connections_when_a_released_onboarding_id_collides_with_canonical_intent() {
    let released = provider(
        "custom:onboarding-lmstudio",
        "http://old-mac.example.test:1234/v1",
        json!({
            "label": "Remote LM Studio",
            "models": ["remote-model"],
            "defaultModel": "remote-model",
            "needsKey": false,
            "deployment": "local",
        }),
    );
    let canonical = provider(
        "custom:lmstudio",
        "http://127.0.0.1:1234/v1",
        json!({
            "label": "This Mac",
            "models": ["local-model"],
            "defaultModel": "local-model",
            "needsKey": false,
            "deployment": "local",
        }),
    );
    let mut config = shape(vec![released.clone(), canonical.clone()], "custom:onboarding-lmstudio", None);

    assert!(migrate_pi_provider_config(&mut config, None));
    assert_eq!(ids(&config), ["custom:lmstudio-2", "custom:lmstudio"]);
    assert_eq!(config.providers[0].get("baseUrl"), released.get("baseUrl"));
    assert_eq!(config.providers[1].get("baseUrl"), canonical.get("baseUrl"));
    assert_eq!(aliases(&config), json!({ "custom:onboarding-lmstudio": "custom:lmstudio-2" }));
    assert_eq!(config.last_provider_id.as_deref(), Some("custom:lmstudio-2"));
    assert!(is_lm_studio_provider_id("custom:lmstudio-2"));
    assert!(is_ollama_provider_id("custom:ollama-2"));
    assert!(!is_lm_studio_provider_id("custom:lmstudio-work"));
    assert!(!migrate_pi_provider_config(&mut config, None));
}

/// ts: keeps every edited preset custom and never lets a future Pi ID claim it
#[test]
fn keeps_every_edited_preset_custom_and_never_lets_a_future_pi_id_claim_it() {
    let mut config = shape(
        vec![
            provider(
                "openai",
                "https://gateway.example.test/v1",
                json!({
                    "label": "Work gateway",
                    "defaultModel": "my-fine-tune",
                    "models": ["my-fine-tune"],
                    "modelMetadata": { "my-fine-tune": { "source": "provider", "reasoning": true } },
                }),
            ),
            provider("custom:openai-legacy", "https://already-used.example.test/v1", json!({ "isPreset": false })),
        ],
        "openai",
        None,
    );

    assert!(migrate_pi_provider_config(&mut config, None));
    assert_eq!(config.last_provider_id.as_deref(), Some("custom:openai-legacy-2"));
    assert_eq!(aliases(&config), json!({ "openai": "custom:openai-legacy-2" }));
    assert_eq!(
        config.providers[0],
        provider(
            "custom:openai-legacy-2",
            "https://gateway.example.test/v1",
            json!({
                "label": "Work gateway (custom)",
                "defaultModel": "my-fine-tune",
                "models": ["my-fine-tune"],
                "modelMetadata": { "my-fine-tune": { "source": "provider", "reasoning": true } },
                "isPreset": false,
                "isBuiltin": false,
            }),
        )
    );
}

/// ts: generated IDs avoid alias sources and remembered providers resolve to the terminal alias
#[test]
fn generated_ids_avoid_alias_sources_and_remembered_providers_resolve_to_the_terminal_alias() {
    let mut config = shape(
        vec![provider("foo", "http://localhost:1234/v1", json!({ "needsKey": false, "deployment": "local" }))],
        "custom:foo",
        Some(json!({ "custom:foo": "foo" })),
    );

    assert!(migrate_pi_provider_config(&mut config, None));
    assert_eq!(ids(&config), ["custom:foo-2"]);
    assert_eq!(aliases(&config), json!({ "custom:foo": "custom:foo-2", "foo": "custom:foo-2" }));
    assert_eq!(config.last_provider_id.as_deref(), Some("custom:foo-2"));
    assert!(!migrate_pi_provider_config(&mut config, None));
}

/// ts: generated custom IDs stay inside the portable schema budget
#[test]
fn generated_custom_ids_stay_inside_the_portable_schema_budget() {
    let source_id = "x".repeat(MAX_CONFIG_ID_LENGTH);
    let mut config = shape(
        vec![provider(&source_id, "http://localhost:1234/v1", json!({ "needsKey": false, "deployment": "local" }))],
        &source_id,
        None,
    );

    assert!(migrate_pi_provider_config(&mut config, None));
    let migrated = config.providers[0].get("id").and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(migrated.encode_utf16().count(), MAX_CONFIG_ID_LENGTH);
    assert_eq!(aliases(&config).get(&source_id).and_then(Value::as_str), Some(migrated.as_str()));
    assert_eq!(config.last_provider_id.as_deref(), Some(migrated.as_str()));
    assert!(!migrate_pi_provider_config(&mut config, None));
}
